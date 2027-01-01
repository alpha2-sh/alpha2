use alpha2_audio::{ChannelLayout, Interpolator, MAX_SOURCE_SAMPLE, sound_sample};
use alpha2_eval::ActiveAudioClip;
use alpha2_media::{AudioBlock, AudioBlockProvider, SourceId};
use alpha2_model::{LOOP_FADE_SECONDS, LoopMode, TimeMap};
use alpha2_time::{MediaTime, TICKS_PER_SECOND, TimeRange};

use crate::downmix::{ChannelMix, Downmix};
use crate::{AudioMisfit, EngineError, EngineProject};

use super::curve_read::{curve_requests, stretched_runs};
use super::stretch_read::{Part, Searched, stretched_requests, stretches};
use super::{AudioNeed, AudioRenderer, Fill, MAX_CACHED_WEIGHTS};

impl AudioRenderer {
    /// Reads one clip's source window into `clip_a` (or only checks it, with [`Fill::Presence`]).
    /// Returns whether every requested sample came from supplied media.
    ///
    /// # Errors
    /// [`EngineError::AudioMisfit`] when a supplied block does not fit the clip's channel map or
    /// names other speakers than it carries planes.
    pub(super) fn fill_clip(
        &mut self,
        snapshot: &EngineProject,
        clip: &ActiveAudioClip,
        read: &ClipRead,
        provider: &dyn AudioBlockProvider,
        fill: Fill,
    ) -> Result<bool, EngineError> {
        self.misfit = None;
        let complete = self.read_clip(snapshot, clip, read, provider, fill);
        match self.misfit.take() {
            Some(misfit) => Err(EngineError::AudioMisfit {
                clip: clip.clip_id.to_string(),
                misfit,
            }),
            None => Ok(complete),
        }
    }

    pub(super) fn downmix_or_record_misfit(
        &mut self,
        clip: &ActiveAudioClip,
        source: &AudioBlock,
    ) -> Option<Downmix> {
        clip_downmix(clip, source, self.layout)
            .map_err(|misfit| {
                self.misfit.get_or_insert(misfit);
            })
            .ok()
    }

    fn read_clip(
        &mut self,
        snapshot: &EngineProject,
        clip: &ActiveAudioClip,
        read: &ClipRead,
        provider: &dyn AudioBlockProvider,
        fill: Fill,
    ) -> bool {
        let (first_sample, count, content) = (read.first, read.window.count, read.window.content);
        if fill == Fill::Samples {
            for channel in 0..self.layout.channels() {
                self.clip_a[channel][..count].fill(0.0);
            }
        }
        // Past the clip's end is the silence that flushes its chain.
        let mut complete = true;
        for span in read_spans(clip, first_sample, content, self.sample_rate) {
            complete &= self.read_span(snapshot, &span, provider, fill);
        }
        complete
    }

    fn read_span(
        &mut self,
        snapshot: &EngineProject,
        span: &ReadSpan<'_>,
        provider: &dyn AudioBlockProvider,
        fill: Fill,
    ) -> bool {
        let rate = self.sample_rate;
        let &ReadSpan {
            ref clip,
            sample,
            index,
            length,
        } = span;
        match clip.time_map {
            // A frozen clip is silent.
            TimeMap::Freeze { .. } => true,
            TimeMap::Forward | TimeMap::Reverse if stretches(clip) => {
                self.read_stretched(clip, None, sample, index, length, provider, fill)
            }
            TimeMap::Forward | TimeMap::Reverse => {
                let reversed = *clip.time_map == TimeMap::Reverse;
                SourceMap::stretched(clip, reversed, rate).is_some_and(|map| {
                    self.read_source(clip, &map, sample, index, length, provider, fill)
                })
            }
            TimeMap::Loop { mode } => self.fill_loop(span, *mode, provider, fill),
            TimeMap::Curve { .. } => self.fill_curve(snapshot, span, provider, fill),
        }
    }

    /// Reads a looping clip one pass at a time. A repeating loop fades out and in around each wrap.
    fn fill_loop(
        &mut self,
        span: &ReadSpan<'_>,
        mode: LoopMode,
        provider: &dyn AudioBlockProvider,
        fill: Fill,
    ) -> bool {
        let clip = &span.clip;
        let rate = self.sample_rate;
        let end = clip.timeline_range.end().ticks();
        let fade = wrap_fade(rate);
        let mut complete = true;
        let mapped = loop_pieces(clip, mode, span.sample, span.length, rate, |piece| {
            let index = span.index + piece.index;
            complete &= self.read_source(
                clip,
                &piece.map,
                piece.sample,
                index,
                piece.length,
                provider,
                fill,
            );
            if mode == LoopMode::Repeat && fill == Fill::Samples {
                // Fade around wraps inside the clip only; its own ends have authored fades.
                let fade_in = (piece.pass > 0).then(|| sample_at_or_after(piece.pass_start, rate));
                let fade_out = (piece.pass_end < end).then_some(piece.piece_end);
                self.fade_wraps(piece.sample, index, piece.length, fade_in, fade_out, fade);
            }
        });
        mapped && complete
    }

    /// Applies a linear `fade`-sample ramp after the wrap at `fade_in` and before the one at
    /// `fade_out`, centred between the samples either side of the wrap.
    pub(super) fn fade_wraps(
        &mut self,
        first_sample: i64,
        offset: usize,
        count: usize,
        fade_in: Option<i64>,
        fade_out: Option<i64>,
        fade: i64,
    ) {
        #[allow(clippy::cast_precision_loss)]
        let fade = fade as f64;
        for index in 0..count {
            let sample = first_sample + i64::try_from(index).unwrap_or(i64::MAX);
            #[allow(clippy::cast_precision_loss)]
            let after = fade_in.map_or(f64::INFINITY, |wrap| (sample - wrap) as f64 + 0.5);
            #[allow(clippy::cast_precision_loss)]
            let before = fade_out.map_or(f64::INFINITY, |wrap| (wrap - sample) as f64 - 0.5);
            let distance = after.min(before);
            if distance >= fade {
                continue;
            }
            #[allow(clippy::cast_possible_truncation)]
            let gain = (distance / fade).clamp(0.0, 1.0) as f32;
            for channel in 0..self.layout.channels() {
                self.clip_a[channel][offset + index] *= gain;
            }
        }
    }

    /// Reads `count` project samples from `first_sample` through `map` into `clip_a` at `offset`.
    /// Returns whether every requested sample came from supplied media.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn read_source(
        &mut self,
        clip: &ActiveAudioClip,
        map: &SourceMap,
        first_sample: i64,
        offset: usize,
        count: usize,
        provider: &dyn AudioBlockProvider,
        fill: Fill,
    ) -> bool {
        // Positions are exact rationals, so a source aligned with the project grid copies unchanged.
        let Some((request_start, request_end)) = map.request(first_sample, count) else {
            return false;
        };
        let request_frames =
            usize::try_from(request_end.saturating_sub(request_start)).unwrap_or(0);
        let Some(span) = provider.block(
            clip.source_id,
            clip.audio.stream,
            request_start,
            request_frames,
        ) else {
            return false;
        };
        // An uncovered part of the window is media that has not arrived, not silence.
        if !span.covers(request_start, request_end) {
            return false;
        }
        let source = span.block;
        if source.sample_rate != self.sample_rate {
            return false;
        }

        let Some(downmix) = self.downmix_or_record_misfit(clip, source) else {
            return false;
        };
        if fill == Fill::Presence {
            return true;
        }
        #[cfg(test)]
        {
            self.samples_read += count;
        }
        let read = SourceRead {
            planes: SourcePlanes::of(source, request_start, request_end),
            downmix: &downmix,
            start: source.start_sample,
            offset,
            count,
        };
        match (map.cursor(first_sample), map.interpolator()) {
            // The divisor does not fit the cursor, so divide per sample.
            (None, interpolator) => self.read_divided(&read, map, first_sample, interpolator),
            (Some(cursor), None) => self.read_copied(&read, cursor),
            (Some(cursor), Some(interpolator)) => {
                self.read_filtered(&read, map, cursor, interpolator);
            }
        }
        true
    }

    /// [`Self::read_source`] where every position lands on a whole source sample.
    fn read_copied(&mut self, read: &SourceRead<'_>, cursor: RationalCursor) {
        let Some(first) = cursor.whole.checked_sub(read.start) else {
            return;
        };
        for channel in 0..self.layout.channels() {
            let mix = read.downmix.channel(channel);
            let mut at = first;
            let outputs = &mut self.clip_a[channel][read.offset..read.offset + read.count];
            if let Some(plane) = mix.unity() {
                let plane = read.planes.planes[plane].as_slice();
                for output in outputs {
                    *output = copied(plane, at, read.planes.sound);
                    at = at.wrapping_add(cursor.step_whole);
                }
            } else {
                for output in outputs {
                    *output = mixed_sample(mix, read.planes, at);
                    at = at.wrapping_add(cursor.step_whole);
                }
            }
        }
    }

    /// [`Self::read_source`] through `interpolator`. When the fractional positions repeat with a
    /// short period (small speed ratios), each phase's weights are computed once per read.
    fn read_filtered(
        &mut self,
        read: &SourceRead<'_>,
        map: &SourceMap,
        mut cursor: RationalCursor,
        interpolator: Interpolator,
    ) {
        let mut weights = std::mem::take(&mut self.weights);
        let reach = interpolator.half_taps() - 1;
        let taps = usize::try_from(2 * interpolator.half_taps()).unwrap_or(0);
        let phases = usize::try_from(cursor.period())
            .ok()
            .filter(|&period| period <= read.count / 2 && period * taps <= MAX_CACHED_WEIGHTS);
        if let Some(phases) = phases {
            weights.resize(phases * taps, 0.0);
            let mut scratch = std::mem::take(&mut self.phase_weights);
            let mut walk = cursor;
            for row in weights.chunks_exact_mut(taps) {
                interpolator.weights(map.fraction(&walk).1, &mut scratch);
                row.copy_from_slice(&scratch);
                walk.advance();
            }
            self.phase_weights = scratch;
        }
        let mut phase = 0;
        for index in 0..read.count {
            let (whole, fraction) = map.fraction(&cursor);
            cursor.advance();
            let row = if let Some(phases) = phases {
                let row = phase;
                phase = if phase + 1 == phases { 0 } else { phase + 1 };
                &weights[row * taps..(row + 1) * taps]
            } else {
                interpolator.weights(fraction, &mut weights);
                &weights[..]
            };
            let Some(first) = whole
                .checked_sub(read.start)
                .and_then(|at| at.checked_sub(reach))
            else {
                continue;
            };
            for channel in 0..self.layout.channels() {
                self.clip_a[channel][read.offset + index] =
                    filtered_sample(read.downmix.channel(channel), read.planes, first, row);
            }
        }
        self.weights = weights;
    }

    /// [`Self::read_source`] for a map whose divisor does not fit a cursor.
    fn read_divided(
        &mut self,
        read: &SourceRead<'_>,
        map: &SourceMap,
        first_sample: i64,
        interpolator: Option<Interpolator>,
    ) {
        let mut weights = std::mem::take(&mut self.weights);
        for index in 0..read.count {
            let sample = first_sample + i64::try_from(index).unwrap_or(0);
            let Some((whole, fraction)) = map.position(sample) else {
                continue;
            };
            let Some(at) = whole.checked_sub(read.start) else {
                continue;
            };
            if let Some(interpolator) = interpolator {
                interpolator.weights(fraction, &mut weights);
            }
            for channel in 0..self.layout.channels() {
                let mix = read.downmix.channel(channel);
                self.clip_a[channel][read.offset + index] = match interpolator {
                    None => mixed_sample(mix, read.planes, at),
                    Some(interpolator) => filtered_sample(
                        mix,
                        read.planes,
                        at - interpolator.half_taps() + 1,
                        &weights,
                    ),
                };
            }
        }
        self.weights = weights;
    }
}

pub(super) fn ticks_at(sample: i64, sample_rate: u32) -> i64 {
    checked_ticks_at(sample, sample_rate).unwrap_or(i64::MAX)
}

/// The tick position of a sample, or `None` when it does not fit in ticks.
pub(super) fn checked_ticks_at(sample: i64, sample_rate: u32) -> Option<i64> {
    let rate = i128::from(sample_rate.max(1));
    i64::try_from((i128::from(sample) * i128::from(TICKS_PER_SECOND)).div_euclid(rate)).ok()
}

/// A source block and where its samples go in `clip_a`.
#[derive(Clone, Copy)]
pub(super) struct SourcePlanes<'a> {
    pub(super) planes: &'a [Vec<f32>],
    pub(super) sound: bool,
}

impl<'a> SourcePlanes<'a> {
    pub(super) fn unchecked(block: &'a AudioBlock) -> Self {
        Self {
            planes: &block.channels,
            sound: false,
        }
    }

    pub(super) fn of(block: &'a AudioBlock, from: i64, to: i64) -> Self {
        let place = |at: i64| usize::try_from(at.saturating_sub(block.start_sample)).unwrap_or(0);
        let (from, to) = (place(from), place(to));
        let sound = |plane: &Vec<f32>| {
            let to = to.min(plane.len());
            plane[from.min(to)..to].iter().fold(true, |sound, sample| {
                sound & (sample.abs() <= MAX_SOURCE_SAMPLE)
            })
        };
        Self {
            planes: &block.channels,
            sound: block.channels.iter().all(sound),
        }
    }
}

pub(super) struct SourceRead<'a> {
    pub(super) planes: SourcePlanes<'a>,
    pub(super) downmix: &'a Downmix,
    /// The source sample the planes start at.
    pub(super) start: i64,
    pub(super) offset: usize,
    pub(super) count: usize,
}

/// How one block reads one clip: see [`AudioRenderer::clip_read`].
pub(super) struct ClipRead {
    pub(super) bus: usize,
    pub(super) bus_input: i64,
    pub(super) slot: Option<(usize, usize)>,
    /// The project sample of the clip's first read sample.
    pub(super) first: i64,
    pub(super) window: ClipWindow,
}

pub(super) struct ReadSpan<'a> {
    pub(super) clip: ActiveAudioClip<'a>,
    pub(super) sample: i64,
    pub(super) index: usize,
    pub(super) length: usize,
}

pub(super) fn read_spans<'a>(
    clip: &ActiveAudioClip<'a>,
    first_sample: i64,
    count: usize,
    rate: u32,
) -> impl Iterator<Item = ReadSpan<'a>> + use<'a> {
    let end = first_sample.saturating_add(i64::try_from(count).unwrap_or(i64::MAX));
    clip.read_as()
        .map(move |clip| {
            let range = clip.timeline_range;
            let from = sample_at_or_after(range.start().ticks(), rate).max(first_sample);
            let to = sample_at_or_after(range.end().ticks(), rate).min(end);
            (clip, from, to)
        })
        .take_while(move |&(_, from, _)| from < end)
        .filter(|(_, from, to)| from < to)
        .map(move |(clip, from, to)| ReadSpan {
            clip,
            sample: from,
            index: usize::try_from(from - first_sample).unwrap_or(0),
            length: usize::try_from(to - from).unwrap_or(0),
        })
}

/// Where a clip lands in one block of its chain's input.
#[derive(Clone, Copy)]
pub(super) struct ClipWindow {
    /// First block sample the clip covers.
    pub(super) offset: usize,
    /// Samples the chain runs for, including the flush.
    pub(super) count: usize,
    /// Of those, samples read from the source; the rest are silence.
    pub(super) content: usize,
}

/// The first tick at or after a sample, or `None` when it does not fit.
pub(super) fn ticks_at_or_after(sample: i64, sample_rate: u32) -> Option<i64> {
    let rate = i128::from(sample_rate.max(1));
    let numerator = i128::from(sample) * i128::from(TICKS_PER_SECOND);
    i64::try_from(numerator.div_euclid(rate) + i128::from(numerator.rem_euclid(rate) != 0)).ok()
}

pub(crate) fn clip_downmix(
    clip: &ActiveAudioClip,
    source: &AudioBlock,
    layout: ChannelLayout,
) -> Result<Downmix, AudioMisfit> {
    let channels = source.channels.len();
    let speakers = AudioMisfit::Speakers {
        speakers: source.speakers.channels(),
        channels,
    };
    if source.speakers.channels() != channels {
        return Err(speakers);
    }
    match &clip.audio.channel_map {
        Some(map) => Downmix::mapped(map, channels, layout)
            .map_err(|channel| AudioMisfit::MissingChannel { channel, channels }),
        None => Downmix::new(source.speakers.speakers(), layout).ok_or(speakers),
    }
}

/// Adds `source_range` to `needs`, merged with every need of that source stream it overlaps or
/// touches.
pub(super) fn merge_need(
    needs: &mut Vec<AudioNeed>,
    source_id: &SourceId,
    stream: Option<u32>,
    mut source_range: TimeRange,
) {
    // A new range can bridge two existing needs, so keep absorbing until none touch.
    while let Some(index) = needs.iter().position(|need| {
        need.source_id == *source_id
            && need.stream == stream
            && need.source_range.start() <= source_range.end()
            && source_range.start() <= need.source_range.end()
    }) {
        let existing = needs.remove(index).source_range;
        let merged_start = existing.start().min(source_range.start());
        let merged_end = existing.end().max(source_range.end());
        if let Ok(merged) = TimeRange::new(merged_start, merged_end) {
            source_range = merged;
        }
    }
    needs.push(AudioNeed {
        source_id: source_id.clone(),
        stream,
        source_range,
    });
}

/// Calls `request` with each source window `[from, to)` that [`AudioRenderer::fill_clip`] would
/// read for the same arguments.
#[expect(
    clippy::too_many_arguments,
    reason = "a read is a clip, a span of it, how far it is searched and the part to supply"
)]
pub(super) fn source_requests(
    snapshot: &EngineProject,
    searched: Searched<'_>,
    part: Part,
    clip: &ActiveAudioClip,
    first_sample: i64,
    count: usize,
    rate: u32,
    mut request: impl FnMut(i64, i64),
) -> bool {
    let mut to_search = false;
    for span in read_spans(clip, first_sample, count, rate) {
        to_search |= span_requests(snapshot, searched, part, &span, rate, &mut request);
    }
    to_search
}

fn span_requests(
    snapshot: &EngineProject,
    searched: Searched<'_>,
    part: Part,
    span: &ReadSpan<'_>,
    rate: u32,
    mut request: impl FnMut(i64, i64),
) -> bool {
    let &ReadSpan {
        ref clip,
        sample: first_sample,
        length: count,
        ..
    } = span;
    if stretches(clip) {
        let mut to_search = false;
        stretched_runs(snapshot, span, rate, |run, from, length| {
            to_search |=
                stretched_requests(searched, part, clip, run, from, length, rate, &mut request);
        });
        return to_search;
    }
    match clip.time_map {
        TimeMap::Freeze { .. } => {}
        TimeMap::Curve { .. } => curve_requests(clip, first_sample, count, rate, request),
        TimeMap::Forward | TimeMap::Reverse => {
            let reversed = *clip.time_map == TimeMap::Reverse;
            if let Some((from, to)) = SourceMap::stretched(clip, reversed, rate)
                .and_then(|map| map.request(first_sample, count))
            {
                request(from, to);
            }
        }
        TimeMap::Loop { mode } => {
            loop_pieces(clip, *mode, first_sample, count, rate, |piece| {
                if let Some((from, to)) = piece.map.request(piece.sample, piece.length) {
                    request(from, to);
                }
            });
        }
    }
    false
}

pub(super) fn wrap_fade(rate: u32) -> i64 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let samples = (f64::from(rate) * LOOP_FADE_SECONDS).round() as i64;
    samples.max(1)
}

/// One pass's share of a looping clip's read.
struct LoopPiece {
    /// The project sample the piece starts at; `index` is its offset into the read.
    sample: i64,
    index: usize,
    length: usize,
    /// The pass number; `pass_start` and `pass_end` are in timeline ticks.
    pass: i64,
    pass_start: i64,
    pass_end: i64,
    /// The first project sample of the next pass.
    piece_end: i64,
    map: SourceMap,
}

/// Cuts a looping clip's read at its wraps and calls `piece` for each pass. Returns false if the
/// clip cannot be mapped.
fn loop_pieces(
    clip: &ActiveAudioClip,
    mode: LoopMode,
    first_sample: i64,
    count: usize,
    rate: u32,
    mut piece: impl FnMut(LoopPiece),
) -> bool {
    let Some(period) = clip.source_range.duration().map(MediaTime::ticks) else {
        return false;
    };
    if period <= 0 {
        return false;
    }
    let start = clip.timeline_range.start().ticks();
    let mut index = 0;
    while index < count {
        let sample = first_sample + i64::try_from(index).unwrap_or(i64::MAX);
        let pass = (ticks_at(sample, rate) - start).div_euclid(period);
        let Some(pass_start) = pass
            .checked_mul(period)
            .and_then(|ticks| ticks.checked_add(start))
        else {
            return false;
        };
        let pass_end = pass_start.saturating_add(period);
        let piece_end = sample_at_or_after(pass_end, rate);
        let length = usize::try_from(piece_end.saturating_sub(sample))
            .unwrap_or(usize::MAX)
            .clamp(1, count - index);
        let reversed = mode == LoopMode::PingPong && pass.rem_euclid(2) == 1;
        let Some(map) = SourceMap::pass(clip, pass_start, reversed, rate) else {
            return false;
        };
        piece(LoopPiece {
            sample,
            index,
            length,
            pass,
            pass_start,
            pass_end,
            piece_end,
            map,
        });
        index += length;
    }
    true
}

pub(super) fn sample_at_or_after(ticks: i64, sample_rate: u32) -> i64 {
    let rate = i128::from(sample_rate.max(1));
    let numerator = i128::from(ticks) * rate;
    let denominator = i128::from(TICKS_PER_SECOND);
    let value =
        numerator.div_euclid(denominator) + i128::from(numerator.rem_euclid(denominator) != 0);
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(super) fn mixed_sample(mix: &ChannelMix, source: SourcePlanes<'_>, index: i64) -> f32 {
    let SourcePlanes { planes, sound } = source;
    if let Some(plane) = mix.unity() {
        return copied(&planes[plane], index, sound);
    }
    let mut sum = 0.0;
    for &(plane, weight) in mix.terms() {
        sum += weight * copied(&planes[plane], index, sound);
    }
    sum
}

/// Like [`mixed_sample`], filtering source samples `first..` by `weights`.
pub(super) fn filtered_sample(
    mix: &ChannelMix,
    source: SourcePlanes<'_>,
    first: i64,
    weights: &[f64],
) -> f32 {
    let SourcePlanes { planes, sound } = source;
    if let Some(plane) = mix.unity() {
        return filtered(&planes[plane], first, weights, sound);
    }
    let mut sum = 0.0;
    for &(plane, weight) in mix.terms() {
        sum += weight * filtered(&planes[plane], first, weights, sound);
    }
    sum
}

fn copied(plane: &[f32], index: i64, sound: bool) -> f32 {
    let value = usize::try_from(index)
        .ok()
        .and_then(|index| plane.get(index).copied())
        .unwrap_or(0.0);
    if sound { value } else { sound_sample(value) }
}

/// The weighted sum of `plane[first..first + weights.len()]`, treating samples as [`copied`] does.
/// Four interleaved running sums added pairwise give a fixed order (identical on every platform)
/// without one long dependency chain.
pub(super) fn filtered(plane: &[f32], first: i64, weights: &[f64], sound: bool) -> f32 {
    let inside = usize::try_from(first).ok().filter(|&from| {
        from.checked_add(weights.len())
            .is_some_and(|end| end <= plane.len())
    });
    let mut sums = [0.0_f64; 4];
    match inside {
        Some(from) if sound => {
            let (weight_quads, weight_rest) = weights.as_chunks::<4>();
            let (sample_quads, sample_rest) = plane[from..from + weights.len()].as_chunks::<4>();
            for (weight, value) in weight_quads.iter().zip(sample_quads) {
                for lane in 0..4 {
                    sums[lane] += weight[lane] * f64::from(value[lane]);
                }
            }
            for (lane, (weight, value)) in weight_rest.iter().zip(sample_rest).enumerate() {
                sums[lane] += weight * f64::from(*value);
            }
        }
        _ => {
            for (index, (at, weight)) in (first..).zip(weights).enumerate() {
                sums[index % 4] += weight * f64::from(copied(plane, at, sound));
            }
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    let value = ((sums[0] + sums[1]) + (sums[2] + sums[3])) as f32;
    value
}

/// Where each project sample of a clip reads its source, in source samples.
///
/// `p(n) = (a + n * b) / d` with integer terms, so positions are exact and independent of the
/// tick grid.
pub(super) struct SourceMap {
    pub(super) a: i128,
    pub(super) b: i128,
    pub(super) d: i128,
}

impl SourceMap {
    /// A forward or reverse clip's timeline range stretched over its source range. Reversed reads
    /// the forward positions in the opposite order.
    pub(super) fn stretched(clip: &ActiveAudioClip, reversed: bool, rate: u32) -> Option<Self> {
        let timeline = clip.timeline_range;
        let forward = Self::line(
            i128::from(timeline.start().ticks()),
            i128::from(clip.source_range.start().ticks()),
            i128::from(timeline.duration()?.ticks()),
            i128::from(clip.source_range.duration()?.ticks()),
            rate,
        )?;
        if !reversed {
            return Some(forward);
        }
        forward.mirrored(
            sample_at_or_after(timeline.start().ticks(), rate),
            sample_at_or_after(timeline.end().ticks(), rate),
        )
    }

    /// One loop pass starting at timeline tick `pass_start`, at source speed.
    pub(super) fn pass(
        clip: &ActiveAudioClip,
        pass_start: i64,
        reversed: bool,
        rate: u32,
    ) -> Option<Self> {
        let period = clip.source_range.duration()?.ticks();
        let forward = Self::line(
            i128::from(pass_start),
            i128::from(clip.source_range.start().ticks()),
            i128::from(period),
            i128::from(period),
            rate,
        )?;
        if !reversed {
            return Some(forward);
        }
        forward.mirrored(
            sample_at_or_after(pass_start, rate),
            sample_at_or_after(pass_start.checked_add(period)?, rate),
        )
    }

    /// This map mirrored over `first..last`: sample `n` reads what `first + last - 1 - n` reads.
    pub(super) fn mirrored(&self, first: i64, last: i64) -> Option<Self> {
        let pivot = i128::from(first)
            .checked_add(i128::from(last))?
            .checked_sub(1)?;
        Some(Self {
            a: self.a.checked_add(pivot.checked_mul(self.b)?)?,
            b: self.b.checked_neg()?,
            d: self.d,
        })
    }

    /// The line through source tick `s0` at timeline tick `t0`, advancing
    /// `source` ticks per `timeline` ticks: backwards when `source` is negative.
    pub(super) fn line(
        t0: i128,
        s0: i128,
        timeline: i128,
        source: i128,
        rate: u32,
    ) -> Option<Self> {
        if timeline <= 0 || source == 0 {
            return None;
        }
        let divisor = gcd(timeline, source);
        let (timeline, source) = (timeline / divisor, source / divisor);
        let rate = i128::from(rate);
        let ticks = i128::from(TICKS_PER_SECOND);
        // p(n) = (s0 + (n * TPS / rate - t0) * source / timeline) * rate / TPS
        let a = rate.checked_mul(
            s0.checked_mul(timeline)?
                .checked_sub(t0.checked_mul(source)?)?,
        )?;
        let b = ticks.checked_mul(source)?;
        let d = ticks.checked_mul(timeline)?;
        Some(Self { a, b, d })
    }

    /// The source sample at or before `sample`, and the fraction toward the next.
    pub(super) fn position(&self, sample: i64) -> Option<(i64, f64)> {
        let numerator = self
            .a
            .checked_add(i128::from(sample).checked_mul(self.b)?)?;
        let whole = i64::try_from(numerator.div_euclid(self.d)).ok()?;
        let remainder = numerator.rem_euclid(self.d);
        #[allow(clippy::cast_precision_loss)]
        let fraction = remainder as f64 / self.d as f64;
        Some((whole, fraction))
    }

    /// The interpolation filter, or `None` at unity speed with every position on a source sample.
    pub(super) fn interpolator(&self) -> Option<Interpolator> {
        if self.b.unsigned_abs() == self.d.unsigned_abs() && self.a.rem_euclid(self.d) == 0 {
            return None;
        }
        #[allow(clippy::cast_precision_loss)]
        let speed = self.b.unsigned_abs() as f64 / self.d.unsigned_abs() as f64;
        Some(Interpolator::new(speed))
    }

    /// The source window `[from, to)` that reading `count` samples from `first_sample` touches,
    /// including [`Interpolator`] taps. The map is linear, so the endpoints bound it.
    pub(super) fn request(&self, first_sample: i64, count: usize) -> Option<(i64, i64)> {
        let last_sample = first_sample.checked_add(i64::try_from(count).ok()?.checked_sub(1)?)?;
        let (first, _) = self.position(first_sample)?;
        let (last, _) = self.position(last_sample)?;
        let (low, high) = (first.min(last), first.max(last));
        let Some(interpolator) = self.interpolator() else {
            return Some((low.max(0), high.saturating_add(1)));
        };
        let half = interpolator.half_taps();
        Some((
            low.saturating_sub(half - 1).max(0),
            high.saturating_add(half + 1),
        ))
    }

    /// A cursor stepping one project sample at a time from `sample`, or `None` if it would not fit.
    pub(super) fn cursor(&self, sample: i64) -> Option<RationalCursor> {
        let numerator = self
            .a
            .checked_add(i128::from(sample).checked_mul(self.b)?)?;
        RationalCursor::new(numerator, self.b, self.d)
    }

    /// What [`Self::position`] returns at the cursor's sample, bit for bit.
    pub(super) fn fraction(&self, cursor: &RationalCursor) -> (i64, f64) {
        // The u64 remainder converts to f64 exactly as the i128 one would.
        #[allow(clippy::cast_precision_loss)]
        let fraction = cursor.remainder as f64 / self.d as f64;
        (cursor.whole, fraction)
    }
}

/// Walks `(numerator + n * step) / divisor` over consecutive `n` with additions instead of 128-bit
/// divisions. The caller bounds the walk so every floor fits in `i64`.
#[derive(Clone, Copy, Debug)]
pub(super) struct RationalCursor {
    pub(super) whole: i64,
    pub(super) remainder: u64,
    pub(super) step_whole: i64,
    pub(super) step_remainder: u64,
    pub(super) divisor: u64,
}

impl RationalCursor {
    pub(super) fn new(numerator: i128, step: i128, divisor: i128) -> Option<Self> {
        // A divisor below 2^63 keeps `remainder + step_remainder` in a u64.
        if divisor <= 0 || divisor > i128::from(i64::MAX) {
            return None;
        }
        Some(Self {
            whole: i64::try_from(numerator.div_euclid(divisor)).ok()?,
            remainder: u64::try_from(numerator.rem_euclid(divisor)).ok()?,
            step_whole: i64::try_from(step.div_euclid(divisor)).ok()?,
            step_remainder: u64::try_from(step.rem_euclid(divisor)).ok()?,
            divisor: u64::try_from(divisor).ok()?,
        })
    }

    /// Steps until the remainder repeats.
    pub(super) const fn period(&self) -> u64 {
        let (mut a, mut b) = (self.step_remainder, self.divisor);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        self.divisor / a
    }

    pub(super) fn advance(&mut self) {
        self.whole = self.whole.wrapping_add(self.step_whole);
        self.remainder += self.step_remainder;
        if self.remainder >= self.divisor {
            self.remainder -= self.divisor;
            self.whole = self.whole.wrapping_add(1);
        }
    }
}

/// [`ticks_at`] for consecutive samples, without a division per sample.
pub(super) fn tick_cursor(sample: i64, sample_rate: u32) -> RationalCursor {
    let ticks = i128::from(TICKS_PER_SECOND);
    RationalCursor::new(
        i128::from(sample) * ticks,
        ticks,
        i128::from(sample_rate.max(1)),
    )
    // Unreachable for blocks `render` accepts; saturates like `ticks_at`.
    .unwrap_or(RationalCursor {
        whole: i64::MAX,
        remainder: 0,
        step_whole: 0,
        step_remainder: 0,
        divisor: 1,
    })
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.abs().max(1)
}
