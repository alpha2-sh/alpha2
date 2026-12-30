//! Reading a clip that keeps or shifts its pitch through [`StretchReader`], not the plain read.
//!
//! Read positions are source samples, negated for a reversed clip, so a grain always reads
//! forward. Each grain's centre sits where the clip's [`SourceMap`] puts that project sample, so
//! speed and picture alignment match the plain read up to the search tolerance.

use std::collections::HashMap;

use alpha2_audio::{Interpolator, SearchSignal, Stretch, StretchReader, sound_sample};
use alpha2_eval::{ActiveAudioClip, TimeCurve};
use alpha2_media::{AudioBlock, AudioBlockProvider, SourceId};
use alpha2_model::{AudioRead, ClipId, TimeMap};
use alpha2_time::{TICKS_PER_SECOND, TimeRange};

use super::{
    AudioRenderer, Fill, SourceMap, SourcePlanes, filtered, mixed_sample, sample_at_or_after,
};
use crate::downmix::Downmix;

const JOIN_GAP_SECONDS: f64 = 0.25;

pub(super) fn read_of(clip: &ActiveAudioClip) -> AudioRead {
    clip.audio
        .read(clip.time_map, clip.timeline_range, clip.source_range)
}

pub(super) fn stretches(clip: &ActiveAudioClip) -> bool {
    read_of(clip).stretches()
}

fn floored(value: f64) -> Option<i64> {
    const I64_RANGE: f64 = 9.0e18;
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the value is whole and inside the range of an i64"
    )]
    (value.abs() < I64_RANGE).then(|| libm::floor(value) as i64)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "sample counts stay far below 2^53"
)]
const fn real(sample: i64) -> f64 {
    sample as f64
}

struct ReadLine {
    whole: i64,
    fraction: f64,
    step: f64,
}

impl ReadLine {
    fn floor_at(&self, stretched_sample: i64) -> Option<i64> {
        self.whole
            .checked_add(floored(self.fraction + real(stretched_sample) * self.step)?)
    }
}

struct Tap {
    at: i64,
    fraction: f64,
    interpolator: Interpolator,
}

impl Tap {
    fn first(&self) -> Option<i64> {
        self.at.checked_sub(self.interpolator.half_taps() - 1)
    }

    fn end(&self) -> Option<i64> {
        self.at.checked_add(self.interpolator.half_taps() + 1)
    }
}

enum Resampling {
    Constant {
        pitch: f64,
        interpolator: Interpolator,
    },
    Along(Vec<Tap>),
}

impl Resampling {
    fn new(pitch: f64) -> Option<Self> {
        (pitch.is_finite() && pitch > 0.0).then(|| Self::Constant {
            pitch,
            interpolator: Interpolator::new(pitch),
        })
    }

    fn along(path: &CurvePath, ratio: f64, clip_first: i64, clip_end: i64) -> Option<Self> {
        if !(ratio.is_finite() && ratio > 0.0) {
            return None;
        }
        let start = path.ends[0].0;
        (clip_first..clip_end)
            .map(|clip_sample| {
                let (position, speed) = path.inside(real(clip_sample));
                let stretched = ratio * (position - start);
                Some(Tap {
                    at: floored(stretched)?,
                    fraction: stretched - libm::floor(stretched),
                    interpolator: Interpolator::new(ratio * speed.abs()),
                })
            })
            .collect::<Option<Vec<Tap>>>()
            .map(Self::Along)
    }

    fn tap(&self, clip_sample: i64) -> Option<Tap> {
        let Self::Constant {
            pitch,
            interpolator,
        } = self
        else {
            return None;
        };
        let position = real(clip_sample) * pitch;
        Some(Tap {
            at: floored(position)?,
            fraction: position - libm::floor(position),
            interpolator: *interpolator,
        })
    }

    fn resample(
        &self,
        stretched: &[Vec<f32>],
        stretched_first: i64,
        clip_first: i64,
        outputs: &mut [&mut [f32]],
        weights: &mut Vec<f64>,
    ) {
        let count = outputs.first().map_or(0, |output| output.len());
        for (index, clip_sample) in (clip_first..).take(count).enumerate() {
            let constant = self.tap(clip_sample);
            let tap = match self {
                Self::Constant { .. } => constant.as_ref(),
                Self::Along(taps) => taps.get(index),
            };
            let Some(tap) = tap else {
                continue;
            };
            let Some(first_tap) = tap.first().and_then(|tap| tap.checked_sub(stretched_first))
            else {
                continue;
            };
            tap.interpolator.weights(tap.fraction, weights);
            for (output, plane) in outputs.iter_mut().zip(stretched) {
                output[index] = filtered(plane, first_tap, weights, true);
            }
        }
    }

    fn stretched_span(&self, clip_first: i64, clip_end: i64) -> Option<(i64, i64)> {
        match self {
            Self::Constant { .. } => Some((
                self.tap(clip_first)?.first()?,
                self.tap(clip_end.checked_sub(1)?)?.end()?,
            )),
            Self::Along(taps) => {
                let mut span = (i64::MAX, i64::MIN);
                for tap in taps {
                    span = (span.0.min(tap.first()?), span.1.max(tap.end()?));
                }
                (span.0 < span.1).then_some(span)
            }
        }
    }
}

pub(super) struct CurveRun<'a> {
    pub(super) curve: TimeCurve<'a>,
    pub(super) number: usize,
    pub(super) falling: bool,
    pub(super) origin: i64,
    pub(super) end: i64,
}

struct CurvePath<'a> {
    curve: TimeCurve<'a>,
    rate: u32,
    falling: bool,
    origin: i64,
    last: f64,
    clip_samples_per_stretched: f64,
    ends: [(f64, f64); 2],
}

impl<'a> CurvePath<'a> {
    fn new(run: &CurveRun<'a>, rate: u32, read: AudioRead) -> Option<Self> {
        let clip_samples_per_stretched = match read {
            AudioRead::PitchedAlong {
                ratio,
                preserve: true,
            } => 1.0 / ratio,
            _ => 1.0,
        };
        if !(clip_samples_per_stretched.is_finite() && clip_samples_per_stretched > 0.0) {
            return None;
        }
        let mut path = Self {
            curve: run.curve,
            rate,
            falling: run.falling,
            origin: run.origin,
            last: real(run.end.checked_sub(run.origin)?.checked_sub(1)?.max(0)),
            clip_samples_per_stretched,
            ends: [(0.0, 0.0); 2],
        };
        path.ends = [path.inside(0.0), path.inside(path.last)];
        Some(path)
    }

    fn inside(&self, clip_sample: f64) -> (f64, f64) {
        let time =
            (real(self.origin) + clip_sample) * real(TICKS_PER_SECOND) / f64::from(self.rate);
        let (value, speed) = self.curve.position(time);
        let position = value * f64::from(self.rate) / real(TICKS_PER_SECOND);
        if self.falling {
            (-position, -speed)
        } else {
            (position, speed)
        }
    }

    fn at(&self, clip_sample: f64) -> f64 {
        let continued =
            |(position, speed): (f64, f64), beyond: f64| position + beyond * speed.max(0.0);
        if clip_sample < 0.0 {
            continued(self.ends[0], clip_sample)
        } else if clip_sample > self.last {
            continued(self.ends[1], clip_sample - self.last)
        } else {
            self.inside(clip_sample).0
        }
    }
}

enum Along<'a> {
    Clip(SourceMap),
    Curve(CurvePath<'a>),
}

/// Where a stretched clip's grains read.
struct GrainMap<'a> {
    along: Along<'a>,
    reversed: bool,
    /// The clip's first project sample, which is the stretch's output sample zero.
    origin: i64,
    hop: i64,
    /// The read positions of the clip's source range, `[from, to)`.
    bounds: (i64, i64),
    pitched: Option<ReadLine>,
}

impl<'a> GrainMap<'a> {
    fn new(
        clip: &ActiveAudioClip,
        run: Option<&CurveRun<'a>>,
        rate: u32,
        hop: i64,
        read: AudioRead,
    ) -> Option<Self> {
        let (along, reversed, origin) = if let Some(run) = run {
            (
                Along::Curve(CurvePath::new(run, rate, read)?),
                run.falling,
                run.origin,
            )
        } else {
            let reversed = *clip.time_map == TimeMap::Reverse;
            (
                Along::Clip(SourceMap::stretched(clip, reversed, rate)?),
                reversed,
                sample_at_or_after(clip.timeline_range.start().ticks(), rate),
            )
        };
        let low = sample_at_or_after(clip.source_range.start().ticks(), rate);
        let high = sample_at_or_after(clip.source_range.end().ticks(), rate);
        let mut grains = Self {
            along,
            reversed,
            origin,
            hop,
            bounds: if reversed {
                (1 - high, 1 - low)
            } else {
                (low, high)
            },
            pitched: None,
        };
        let step = match read {
            AudioRead::Pitched { stretch, .. } => stretch,
            AudioRead::PitchedAlong {
                ratio,
                preserve: false,
            } => 1.0 / ratio,
            _ => return Some(grains),
        };
        if !(step.is_finite() && step > 0.0) {
            return None;
        }
        let (whole, fraction) = grains.read_position(grains.origin)?;
        grains.pitched = Some(ReadLine {
            whole,
            fraction,
            step,
        });
        Some(grains)
    }

    fn read_position(&self, sample: i64) -> Option<(i64, f64)> {
        let map = match &self.along {
            Along::Clip(map) => map,
            Along::Curve(path) => {
                let position = path.at(real(sample.checked_sub(self.origin)?));
                return Some((floored(position)?, position - libm::floor(position)));
            }
        };
        let (whole, fraction) = map.position(sample)?;
        if !self.reversed {
            return Some((whole, fraction));
        }
        if fraction > 0.0 {
            Some((whole.checked_add(1)?.checked_neg()?, 1.0 - fraction))
        } else {
            Some((whole.checked_neg()?, 0.0))
        }
    }

    /// The read position of a grain's start, one hop before its centre, floored in read order.
    fn position(&self, grain: i64) -> Option<i64> {
        let centre = grain.checked_add(1)?.checked_mul(self.hop)?;
        let at = match (&self.pitched, &self.along) {
            (Some(line), _) => line.floor_at(centre)?,
            (None, Along::Curve(path)) => {
                floored(path.at(real(centre) * path.clip_samples_per_stretched))?
            }
            (None, Along::Clip(_)) => self.read_position(self.origin.checked_add(centre)?)?.0,
        };
        at.checked_sub(self.hop)
    }

    const fn source(&self, at: i64) -> i64 {
        if self.reversed { -at } else { at }
    }

    fn fold_for_search(
        &self,
        signal: SearchSignal,
        from: i64,
        channels: usize,
        pieces: &[SourcePiece<'_>],
        plane: &mut Vec<f32>,
        out: &mut [f32],
    ) {
        #[allow(clippy::cast_precision_loss)]
        let (read, scale, sign) = match signal {
            SearchSignal::Mean => (channels, 1.0 / channels as f32, 1.0),
            SearchSignal::HalfDifference => (channels.min(2), 0.5, -1.0),
        };
        out.fill(0.0);
        plane.resize(out.len(), 0.0);
        for channel in 0..read {
            self.fold(from, channel, pieces, plane);
            let weight = if channel == 0 { 1.0 } else { sign };
            for (out, sample) in out.iter_mut().zip(&*plane) {
                *out += weight * sample;
            }
        }
        for out in out {
            *out *= scale;
        }
    }

    fn fold(&self, from: i64, channel: usize, pieces: &[SourcePiece<'_>], out: &mut [f32]) {
        let to = from.saturating_add(i64::try_from(out.len()).unwrap_or(i64::MAX));
        let low = self.bounds.0.clamp(from, to);
        let high = self.bounds.1.clamp(low, to);
        let place = |at: i64| usize::try_from(at - from).unwrap_or(0);
        out[..place(low)].fill(0.0);
        out[place(high)..].fill(0.0);
        let out = &mut out[place(low)..place(high)];
        let earliest = if self.reversed { 1 - high } else { low };
        let index = pieces.partition_point(|piece| piece.requested_end <= earliest);
        let Some(piece) = pieces.get(index) else {
            out.fill(0.0);
            return;
        };
        let block = piece.block;
        let planes = SourcePlanes::unchecked(block);
        let mix = piece.downmix.channel(channel);
        let covered = |plane: usize| {
            let first = usize::try_from(earliest - block.start_sample).ok()?;
            block.channels[plane].get(first..first.checked_add(out.len())?)
        };
        match mix.unity().and_then(covered) {
            Some(samples) => {
                for (out, &sample) in out.iter_mut().zip(samples) {
                    *out = sound_sample(sample);
                }
                if self.reversed {
                    out.reverse();
                }
            }
            None => {
                for (at, out) in (low..high).zip(out) {
                    let index = self.source(at) - block.start_sample;
                    *out = mixed_sample(mix, planes, index);
                }
            }
        }
    }

    /// The source samples of read positions `[from, to)` clamped to the source range.
    fn source_window(&self, from: i64, to: i64) -> Option<(i64, i64)> {
        let (from, to) = (from.max(self.bounds.0), to.min(self.bounds.1));
        if from >= to {
            return None;
        }
        Some(if self.reversed {
            (1 - to, 1 - from)
        } else {
            (from, to)
        })
    }
}

struct SourcePiece<'a> {
    requested_end: i64,
    block: &'a AudioBlock,
    downmix: Downmix,
}

/// What a stretched read of project samples takes.
struct Window<'a> {
    grains: GrainMap<'a>,
    stretched_first: i64,
    stretched_end: i64,
    clip_first: i64,
    resampling: Option<Resampling>,
}

fn window<'a>(
    hop: i64,
    clip: &ActiveAudioClip,
    run: Option<&CurveRun<'a>>,
    first_sample: i64,
    count: usize,
    rate: u32,
) -> Option<Window<'a>> {
    let read = read_of(clip);
    let grains = GrainMap::new(clip, run, rate, hop, read)?;
    let clip_first = first_sample.checked_sub(grains.origin)?;
    let clip_end = clip_first.checked_add(i64::try_from(count).ok()?)?;
    let resampling = match (read, &grains.along) {
        (AudioRead::Pitched { pitch, .. }, _) => Some(Resampling::new(pitch)?),
        (
            AudioRead::PitchedAlong {
                ratio,
                preserve: true,
            },
            _,
        ) => Some(Resampling::new(ratio)?),
        (
            AudioRead::PitchedAlong {
                ratio,
                preserve: false,
            },
            Along::Curve(path),
        ) => Some(Resampling::along(path, ratio, clip_first, clip_end)?),
        _ => None,
    };
    let (stretched_first, stretched_end) = match &resampling {
        Some(resampling) => resampling.stretched_span(clip_first, clip_end)?,
        None => (clip_first, clip_end),
    };
    Some(Window {
        grains,
        stretched_first,
        stretched_end,
        clip_first,
        resampling,
    })
}

impl Window<'_> {
    fn source(&self, reader: &StretchReader, grains: (i64, i64), rate: u32) -> Option<Ranges> {
        let map = &self.grains;
        map.position(grains.0)?;
        map.position(grains.1)?;
        let mut read = Ranges::new();
        let join_gap = floored(JOIN_GAP_SECONDS * f64::from(rate))?;
        reader.stretch().reach_grains(
            grains,
            |grain| map.position(grain).unwrap_or(0),
            |from, to| match read.last_mut() {
                Some(last) if from - last.1 < join_gap => last.1 = last.1.max(to),
                _ => read.push((from, to)),
            },
        );
        let mut source: Ranges = read
            .into_iter()
            .filter_map(|(from, to)| map.source_window(from, to))
            .collect();
        if map.reversed {
            source.reverse();
        }
        Some(source)
    }

    fn render_source(&self, reader: &StretchReader, rate: u32) -> Option<Ranges> {
        self.source(
            reader,
            reader.reads(self.stretched_first, self.stretched_end),
            rate,
        )
    }
}

type Ranges = Vec<(i64, i64)>;

pub(super) struct StretchReaders {
    unread: StretchReader,
    pub(super) slots: StretchSlots,
}

pub(super) type StretchSlots = HashMap<(ClipId, usize), StretchSlot>;

impl StretchReaders {
    pub(super) fn new(sample_rate: u32, channels: usize) -> Self {
        Self {
            unread: StretchReader::new(sample_rate, channels),
            slots: HashMap::new(),
        }
    }

    pub(super) fn take(&mut self) -> StretchSlots {
        std::mem::take(&mut self.slots)
    }

    pub(super) fn put(&mut self, slots: StretchSlots) {
        self.slots = slots;
    }

    pub(super) fn kept(&self) -> StretchSlots {
        self.slots.clone()
    }

    pub(super) fn drop_unused(&mut self, block: u64) {
        self.slots.retain(|_, slot| slot.used_in == block);
    }

    pub(super) const fn unread(&self) -> Searched<'_> {
        Searched {
            unread: &self.unread,
            slots: None,
        }
    }

    pub(super) const fn searched(&self) -> Searched<'_> {
        Searched {
            unread: &self.unread,
            slots: Some(&self.slots),
        }
    }

    fn reader_for(&mut self, clip: &ActiveAudioClip, run: usize, block: u64) -> &mut StretchReader {
        let slot = self
            .slots
            .entry((clip.clip_id.clone(), run))
            .or_insert_with(|| StretchSlot::new(clip, &self.unread));
        if !slot.is_of(clip) {
            *slot = StretchSlot::new(clip, &self.unread);
        }
        slot.used_in = block;
        &mut slot.reader
    }
}

#[derive(Clone, Copy)]
pub(super) struct Searched<'a> {
    unread: &'a StretchReader,
    slots: Option<&'a StretchSlots>,
}

impl<'a> Searched<'a> {
    fn reader(self, clip: &ActiveAudioClip, run: usize) -> &'a StretchReader {
        self.slots
            .and_then(|slots| slots.get(&(clip.clip_id.clone(), run)))
            .filter(|slot| slot.is_of(clip))
            .map_or(self.unread, |slot| &slot.reader)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Part {
    Render,
    NextSearch,
}

/// Calls `request` with each range of source samples `[from, to)` that
/// [`AudioRenderer::read_stretched`] asks for.
#[expect(
    clippy::too_many_arguments,
    reason = "a read is a clip, a span of it, how far it is searched and the part to supply"
)]
pub(super) fn stretched_requests(
    searched: Searched<'_>,
    part: Part,
    clip: &ActiveAudioClip,
    run: Option<&CurveRun<'_>>,
    first_sample: i64,
    count: usize,
    rate: u32,
    mut request: impl FnMut(i64, i64),
) -> bool {
    let reader = searched.reader(clip, run_number(run));
    let Some(window) = window(reader.stretch().hop(), clip, run, first_sample, count, rate) else {
        return false;
    };
    let segment = (part == Part::NextSearch)
        .then(|| reader.segment_to_search(window.stretched_first, window.stretched_end))
        .flatten();
    let source = match segment {
        Some(segment) => window.source(reader, Stretch::chain(segment), rate),
        None => window.render_source(reader, rate),
    };
    let to_search = segment.is_some() && source.is_some();
    for (from, to) in source.unwrap_or_default() {
        request(from, to);
    }
    to_search
}

fn run_number(run: Option<&CurveRun<'_>>) -> usize {
    run.map_or(0, |run| run.number)
}

/// A clip's reader and the clip state it was made for, since its offsets are only valid for that.
#[derive(Clone)]
pub(super) struct StretchSlot {
    source: SourceId,
    stream: Option<u32>,
    channel_map: Option<alpha2_model::ChannelMap>,
    timeline_range: TimeRange,
    source_range: TimeRange,
    time_map: TimeMap,
    read: AudioRead,
    reader: StretchReader,
    used_in: u64,
}

impl StretchSlot {
    fn new(clip: &ActiveAudioClip, unread: &StretchReader) -> Self {
        Self {
            source: clip.source_id.clone(),
            stream: clip.audio.stream,
            channel_map: clip.audio.channel_map.clone(),
            timeline_range: clip.timeline_range,
            source_range: clip.source_range,
            time_map: clip.time_map.clone(),
            read: read_of(clip),
            reader: unread.clone(),
            used_in: 0,
        }
    }

    fn is_of(&self, clip: &ActiveAudioClip) -> bool {
        self.source == *clip.source_id
            && self.stream == clip.audio.stream
            && self.channel_map == clip.audio.channel_map
            && self.timeline_range == clip.timeline_range
            && self.source_range == clip.source_range
            && self.time_map == *clip.time_map
            && self.read == read_of(clip)
    }
}

impl AudioRenderer {
    /// Stretched counterpart of [`AudioRenderer::read_source`]. Returns whether every requested
    /// sample came from supplied media.
    #[expect(
        clippy::too_many_arguments,
        reason = "a read is a clip, a span of it, where it goes and where it comes from"
    )]
    pub(super) fn read_stretched(
        &mut self,
        clip: &ActiveAudioClip,
        run: Option<&CurveRun<'_>>,
        first_sample: i64,
        offset: usize,
        count: usize,
        provider: &dyn AudioBlockProvider,
        fill: Fill,
    ) -> bool {
        let rate = self.sample_rate;
        let reader = self.stretches.searched().reader(clip, run_number(run));
        let hop = reader.stretch().hop();
        let Some((window, source)) =
            window(hop, clip, run, first_sample, count, rate).and_then(|window| {
                let source = window.render_source(reader, rate)?;
                Some((window, source))
            })
        else {
            return false;
        };
        // Wholly outside the source range: `clip_a` already holds silence.
        if source.is_empty() {
            return true;
        }
        let Some(pieces) = self.pieces(clip, &source, provider) else {
            return false;
        };
        if fill == Fill::Presence {
            return true;
        }
        #[cfg(test)]
        {
            self.samples_read += count;
        }

        let grains = &window.grains;
        let channels = self.layout.channels();
        let reader = self
            .stretches
            .reader_for(clip, run_number(run), self.blocks_mixed);
        let mut stretched = match window.resampling {
            Some(_) => {
                let frames =
                    usize::try_from(window.stretched_end - window.stretched_first).unwrap_or(0);
                vec![vec![0.0; frames]; channels]
            }
            None => Vec::new(),
        };
        let mut outputs: Vec<&mut [f32]> = if window.resampling.is_some() {
            stretched.iter_mut().map(Vec::as_mut_slice).collect()
        } else {
            self.clip_a
                .iter_mut()
                .take(channels)
                .map(|plane| &mut plane[offset..offset + count])
                .collect()
        };
        let mut plane = Vec::new();
        reader.render(
            window.stretched_first,
            &mut outputs,
            |grain| grains.position(grain).unwrap_or(0),
            |channel, from, out| grains.fold(from, channel, &pieces, out),
            |signal, from, out| {
                grains.fold_for_search(signal, from, channels, &pieces, &mut plane, out);
            },
        );
        let Some(resampling) = &window.resampling else {
            return true;
        };
        let mut outputs: Vec<&mut [f32]> = self
            .clip_a
            .iter_mut()
            .take(channels)
            .map(|plane| &mut plane[offset..offset + count])
            .collect();
        resampling.resample(
            &stretched,
            window.stretched_first,
            window.clip_first,
            &mut outputs,
            &mut self.weights,
        );
        true
    }

    pub(super) fn search_stretched(
        &mut self,
        clip: &ActiveAudioClip,
        run: Option<&CurveRun<'_>>,
        first_sample: i64,
        count: usize,
        provider: &dyn AudioBlockProvider,
    ) -> bool {
        let rate = self.sample_rate;
        let reader = self.stretches.searched().reader(clip, run_number(run));
        let hop = reader.stretch().hop();
        let Some(window) = window(hop, clip, run, first_sample, count, rate) else {
            return false;
        };
        let Some(segment) = reader.segment_to_search(window.stretched_first, window.stretched_end)
        else {
            return true;
        };
        let Some(pieces) = window
            .source(reader, Stretch::chain(segment), rate)
            .and_then(|source| self.pieces(clip, &source, provider))
        else {
            return false;
        };
        let grains = &window.grains;
        let channels = self.layout.channels();
        let mut plane = Vec::new();
        self.stretches
            .reader_for(clip, run_number(run), self.blocks_mixed)
            .search_segment(
                segment,
                |grain| grains.position(grain).unwrap_or(0),
                |signal, from, out| {
                    grains.fold_for_search(signal, from, channels, &pieces, &mut plane, out);
                },
            );
        true
    }

    fn pieces<'p>(
        &mut self,
        clip: &ActiveAudioClip,
        source: &[(i64, i64)],
        provider: &'p dyn AudioBlockProvider,
    ) -> Option<Vec<SourcePiece<'p>>> {
        source
            .iter()
            .map(|&(from, to)| {
                let frames = usize::try_from(to - from).unwrap_or(0);
                let span = provider.block(clip.source_id, clip.audio.stream, from, frames)?;
                if !span.covers(from, to) || span.block.sample_rate != self.sample_rate {
                    return None;
                }
                Some(SourcePiece {
                    requested_end: to,
                    block: span.block,
                    downmix: self.downmix_or_record_misfit(clip, span.block)?,
                })
            })
            .collect()
    }
}
