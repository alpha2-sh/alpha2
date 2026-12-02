//! Reading a clip that keeps or shifts its pitch through [`StretchReader`] instead of the
//! resampling read. A shifted clip resamples the stretched signal by its pitch ratio.
//!
//! Read positions are source samples, negated for a reversed clip, so a grain always reads
//! forward. Each grain's centre sits where the clip's [`SourceMap`] puts that project sample, so
//! speed and picture alignment match the plain read up to the search tolerance.

use std::collections::HashMap;

use alpha2_audio::{Interpolator, Stretch, StretchReader, StretchSignal};
use alpha2_eval::ActiveAudioClip;
use alpha2_media::{AudioBlock, AudioBlockProvider, SourceId};
use alpha2_model::{AudioRead, ClipId, TimeMap};
use alpha2_time::TimeRange;

use super::{AudioRenderer, Fill, SourceMap, filtered, mixed_sample, sample_at_or_after};
use crate::downmix::Downmix;

fn read_of(clip: &ActiveAudioClip) -> AudioRead {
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

struct Resampling {
    pitch: f64,
    interpolator: Interpolator,
}

impl Resampling {
    fn new(pitch: f64) -> Option<Self> {
        (pitch.is_finite() && pitch > 0.0).then(|| Self {
            pitch,
            interpolator: Interpolator::new(pitch),
        })
    }

    fn stretched_position(&self, clip_sample: i64) -> Option<(i64, f64)> {
        let position = real(clip_sample) * self.pitch;
        let at = floored(position)?;
        Some((at, position - libm::floor(position)))
    }

    fn first_tap(&self, at: i64) -> Option<i64> {
        at.checked_sub(self.interpolator.half_taps() - 1)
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
            let Some((at, fraction)) = self.stretched_position(clip_sample) else {
                continue;
            };
            let Some(first_tap) = self
                .first_tap(at)
                .and_then(|tap| tap.checked_sub(stretched_first))
            else {
                continue;
            };
            self.interpolator.weights(fraction, weights);
            for (output, plane) in outputs.iter_mut().zip(stretched) {
                output[index] = filtered(plane, first_tap, weights);
            }
        }
    }

    fn stretched_span(&self, clip_first: i64, clip_end: i64) -> Option<(i64, i64)> {
        let (low, _) = self.stretched_position(clip_first)?;
        let (high, _) = self.stretched_position(clip_end.checked_sub(1)?)?;
        Some((
            self.first_tap(low)?,
            high.checked_add(self.interpolator.half_taps() + 1)?,
        ))
    }
}

/// Where a stretched clip's grains read.
struct GrainMap {
    map: SourceMap,
    reversed: bool,
    /// The clip's first project sample, which is the stretch's output sample zero.
    origin: i64,
    hop: i64,
    /// The read positions of the clip's source range, `[from, to)`.
    bounds: (i64, i64),
    pitched: Option<ReadLine>,
}

impl GrainMap {
    fn new(clip: &ActiveAudioClip, rate: u32, hop: i64, read: AudioRead) -> Option<Self> {
        let reversed = clip.time_map == TimeMap::Reverse;
        let map = SourceMap::stretched(clip, reversed, rate)?;
        let low = sample_at_or_after(clip.source_range.start().ticks(), rate);
        let high = sample_at_or_after(clip.source_range.end().ticks(), rate);
        let mut grains = Self {
            map,
            reversed,
            origin: sample_at_or_after(clip.timeline_range.start().ticks(), rate),
            hop,
            bounds: if reversed {
                (1 - high, 1 - low)
            } else {
                (low, high)
            },
            pitched: None,
        };
        if let AudioRead::Pitched { stretch, .. } = read {
            if !(stretch.is_finite() && stretch > 0.0) {
                return None;
            }
            let (whole, fraction) = grains.read_position(grains.origin)?;
            grains.pitched = Some(ReadLine {
                whole,
                fraction,
                step: stretch,
            });
        }
        Some(grains)
    }

    fn read_position(&self, sample: i64) -> Option<(i64, f64)> {
        let (whole, fraction) = self.map.position(sample)?;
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
        let at = match &self.pitched {
            Some(line) => line.floor_at(centre)?,
            None => self.read_position(self.origin.checked_add(centre)?)?.0,
        };
        at.checked_sub(self.hop)
    }

    const fn source(&self, at: i64) -> i64 {
        if self.reversed { -at } else { at }
    }

    fn folded(
        &self,
        (from, to): (i64, i64),
        downmix: &Downmix,
        source: &AudioBlock,
        channels: usize,
    ) -> Vec<Vec<f32>> {
        (0..channels)
            .map(|channel| {
                let mix = downmix.channel(channel);
                (from..to)
                    .map(|at| {
                        if at < self.bounds.0 || at >= self.bounds.1 {
                            0.0
                        } else {
                            mixed_sample(
                                mix,
                                &source.channels,
                                self.source(at) - source.start_sample,
                            )
                        }
                    })
                    .collect()
            })
            .collect()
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

/// What a stretched read of project samples takes.
struct Window {
    grains: GrainMap,
    /// The stretch's first output sample.
    first: i64,
    stretched_frames: usize,
    /// The read positions the stretch can touch, `[from, to)`.
    read: (i64, i64),
    source: Option<(i64, i64)>,
    clip_first: i64,
    resampling: Option<Resampling>,
}

fn window(
    stretch: &Stretch,
    clip: &ActiveAudioClip,
    first_sample: i64,
    count: usize,
    rate: u32,
) -> Option<Window> {
    let read = read_of(clip);
    let resampling = match read {
        AudioRead::Pitched { pitch, .. } => Some(Resampling::new(pitch)?),
        AudioRead::Resampled | AudioRead::Stretched => None,
    };
    let grains = GrainMap::new(clip, rate, stretch.hop(), read)?;
    let clip_first = first_sample.checked_sub(grains.origin)?;
    let clip_end = clip_first.checked_add(i64::try_from(count).ok()?)?;
    let (first, end) = match &resampling {
        Some(resampling) => resampling.stretched_span(clip_first, clip_end)?,
        None => (clip_first, clip_end),
    };
    // The map is monotonic, so checking the outermost grains checks every one in between.
    let (low, high) = stretch.grains(first, end);
    grains.position(Stretch::chain(Stretch::segment(low)).0)?;
    grains.position(Stretch::chain(Stretch::segment(high)).1)?;
    let read = stretch.reach_output(first, end, |grain| grains.position(grain).unwrap_or(0));
    let source = grains.source_window(read.0, read.1);
    Some(Window {
        grains,
        first,
        stretched_frames: usize::try_from(end.checked_sub(first)?).ok()?,
        read,
        source,
        clip_first,
        resampling,
    })
}

/// The source samples `[from, to)` that [`AudioRenderer::read_stretched`] asks for.
pub(super) fn stretched_request(
    stretch: &Stretch,
    clip: &ActiveAudioClip,
    first_sample: i64,
    count: usize,
    rate: u32,
) -> Option<(i64, i64)> {
    window(stretch, clip, first_sample, count, rate)?.source
}

/// A clip's reader and the clip state it was made for, since its offsets are only valid for that.
pub(super) struct StretchSlot {
    source: SourceId,
    stream: Option<u32>,
    channel_map: Option<alpha2_model::ChannelMap>,
    timeline_range: TimeRange,
    source_range: TimeRange,
    time_map: TimeMap,
    read: AudioRead,
    reader: StretchReader,
    pub(super) used_in: u64,
}

/// The reader of `clip`, recreated if missing or if the clip changed, marked used in `block`.
fn reader_for<'a>(
    slots: &'a mut HashMap<ClipId, StretchSlot>,
    clip: &ActiveAudioClip,
    rate: u32,
    block: u64,
) -> &'a mut StretchReader {
    let fresh = || StretchSlot {
        source: clip.source_id.clone(),
        stream: clip.audio.stream,
        channel_map: clip.audio.channel_map.clone(),
        timeline_range: clip.timeline_range,
        source_range: clip.source_range,
        time_map: clip.time_map,
        read: read_of(clip),
        reader: StretchReader::new(rate),
        used_in: block,
    };
    let slot = slots.entry(clip.clip_id.clone()).or_insert_with(fresh);
    if slot.source != *clip.source_id
        || slot.stream != clip.audio.stream
        || slot.channel_map != clip.audio.channel_map
        || slot.timeline_range != clip.timeline_range
        || slot.source_range != clip.source_range
        || slot.time_map != clip.time_map
        || slot.read != read_of(clip)
    {
        *slot = fresh();
    }
    slot.used_in = block;
    &mut slot.reader
}

impl AudioRenderer {
    /// Stretched counterpart of [`AudioRenderer::read_source`]. Returns whether every requested
    /// sample came from supplied media.
    pub(super) fn read_stretched(
        &mut self,
        clip: &ActiveAudioClip,
        first_sample: i64,
        count: usize,
        provider: &dyn AudioBlockProvider,
        fill: Fill,
    ) -> bool {
        let rate = self.sample_rate;
        let Some(window) = window(&self.stretch, clip, first_sample, count, rate) else {
            return false;
        };
        // Wholly outside the source range: `clip_a` already holds silence.
        let Some((source_from, source_to)) = window.source else {
            return true;
        };
        let frames = usize::try_from(source_to - source_from).unwrap_or(0);
        let Some(span) = provider.block(clip.source_id, clip.audio.stream, source_from, frames)
        else {
            return false;
        };
        if !span.covers(source_from, source_to) {
            return false;
        }
        let source = span.block;
        if source.sample_rate != rate {
            return false;
        }
        let Some(downmix) = super::clip_downmix(clip, source, self.layout) else {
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
        let (from, _) = window.read;
        let channels = self.layout.channels();
        let planes = grains.folded(window.read, &downmix, source, channels);
        // The search runs on the channel mean, summed in channel order.
        #[allow(clippy::cast_precision_loss)]
        let scale = 1.0 / channels as f32;
        let mono: Vec<f32> = (0..planes[0].len())
            .map(|index| planes.iter().map(|plane| plane[index]).sum::<f32>() * scale)
            .collect();
        let signals: Vec<StretchSignal<'_>> = planes
            .iter()
            .map(|plane| StretchSignal {
                start: from,
                samples: plane,
            })
            .collect();

        let reader = reader_for(&mut self.stretch_slots, clip, rate, self.blocks_mixed);
        let mut stretched = match window.resampling {
            Some(_) => vec![vec![0.0; window.stretched_frames]; channels],
            None => Vec::new(),
        };
        let mut outputs: Vec<&mut [f32]> = if window.resampling.is_some() {
            stretched.iter_mut().map(Vec::as_mut_slice).collect()
        } else {
            self.clip_a
                .iter_mut()
                .take(channels)
                .map(|plane| &mut plane[..count])
                .collect()
        };
        reader.render(
            window.first,
            &mut outputs,
            |grain| grains.position(grain).unwrap_or(0),
            &signals,
            StretchSignal {
                start: from,
                samples: &mono,
            },
        );
        let Some(resampling) = &window.resampling else {
            return true;
        };
        let mut outputs: Vec<&mut [f32]> = self
            .clip_a
            .iter_mut()
            .take(channels)
            .map(|plane| &mut plane[..count])
            .collect();
        resampling.resample(
            &stretched,
            window.first,
            window.clip_first,
            &mut outputs,
            &mut self.weights,
        );
        true
    }
}
