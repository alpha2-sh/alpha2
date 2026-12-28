//! Turns blocks of the project mix into the blocks a timeline audio need asks for.

use std::ops::Range;

use alpha2_audio::{ResampleError, Resampler};
use alpha2_media::SpeakerLayout;

use super::descriptor::AudioChannels;
use super::session::SuppliedAudio;

/// Most project-rate samples [`TimelineAudioRead::wanted`] asks for at once.
pub const TIMELINE_MIX_BLOCK: usize = 4_096;

const BACKWARD_WINDOW_SECONDS: i64 = 1;

struct Asked {
    at_delivered_rate: Range<i64>,
    mix_span_from_timeline_zero: Range<i64>,
    channels: AudioChannels,
}

/// Answers a session's [`super::Need::TimelineAudio`] from the project mix, on every surface.
///
/// Per need: [`Self::begin`], then every block [`Self::wanted`] names, mixed in stereo at exact
/// continuity (the master output, or the need's tap) and handed to [`Self::push`], then
/// [`Self::finish`]. A need that reads on continues the mix; one that reads earlier restarts it
/// a second before, so a backward pass mixes each second once. Another rate is the mix through
/// [`Resampler`], and a mono need the mean of its left and right.
pub struct TimelineAudioRead {
    resampler: Resampler,
    held_start: i64,
    left: Vec<f32>,
    right: Vec<f32>,
    last_span_start: Option<i64>,
    asked: Option<Asked>,
}

impl TimelineAudioRead {
    /// A read of a mix at `project_rate`, delivered at `rate`.
    ///
    /// # Errors
    /// [`ResampleError`] for rates the resampler does not convert between.
    pub fn new(project_rate: u32, rate: u32) -> Result<Self, ResampleError> {
        Ok(Self {
            resampler: Resampler::new(project_rate, rate)?,
            held_start: 0,
            left: Vec::new(),
            right: Vec::new(),
            last_span_start: None,
            asked: None,
        })
    }

    fn held_end(&self) -> i64 {
        self.held_start
            .saturating_add(i64::try_from(self.left.len()).unwrap_or(i64::MAX))
    }

    /// Begins the answer to a need of `frames` frames from `start_sample`, in `channels`.
    pub fn begin(&mut self, start_sample: i64, frames: u32, channels: AudioChannels) {
        let at_delivered_rate = start_sample..start_sample.saturating_add(i64::from(frames));
        let weighed = self.resampler.source_span(at_delivered_rate.clone());
        let span = weighed.start.max(0)..weighed.end.max(0);
        let backward = self.last_span_start.is_some_and(|last| span.start < last);
        self.last_span_start = Some(span.start);
        if !(self.held_start..=self.held_end()).contains(&span.start) {
            let window = BACKWARD_WINDOW_SECONDS * i64::from(self.resampler.source_rate());
            self.held_start = if backward {
                span.start.saturating_sub(window).max(0)
            } else {
                span.start
            };
            self.left.clear();
            self.right.clear();
        } else if !backward {
            let passed = usize::try_from(span.start - self.held_start).unwrap_or(0);
            self.left.drain(..passed);
            self.right.drain(..passed);
            self.held_start = span.start;
        }
        self.asked = Some(Asked {
            at_delivered_rate,
            mix_span_from_timeline_zero: span,
            channels,
        });
    }

    /// The next block of the mix [`Self::push`] takes, as its first project-rate sample and its
    /// length (at most [`TIMELINE_MIX_BLOCK`]); `None` once the need begun can be answered.
    #[must_use]
    pub fn wanted(&self) -> Option<(i64, usize)> {
        let asked = self.asked.as_ref()?;
        let held_end = self.held_end();
        let mix_end = asked.mix_span_from_timeline_zero.end;
        let missing = usize::try_from(mix_end.saturating_sub(held_end)).unwrap_or(0);
        (missing > 0).then(|| (held_end, missing.min(TIMELINE_MIX_BLOCK)))
    }

    /// Takes the block [`Self::wanted`] named: its left and right planes.
    ///
    /// # Errors
    /// When no block is wanted, or the planes are not its length.
    pub fn push(&mut self, left: &[f32], right: &[f32]) -> Result<(), String> {
        let (_, frames) = self
            .wanted()
            .ok_or_else(|| "no block of the mix is wanted".to_owned())?;
        if left.len() != frames || right.len() != frames {
            return Err(format!(
                "the mix block holds {} and {} samples, not the {frames} wanted",
                left.len(),
                right.len()
            ));
        }
        self.left.extend_from_slice(left);
        self.right.extend_from_slice(right);
        Ok(())
    }

    /// The answer to the need begun.
    ///
    /// # Errors
    /// When no need was begun, or [`Self::wanted`] still names a block.
    pub fn finish(&mut self) -> Result<SuppliedAudio, String> {
        if self.wanted().is_some() {
            return Err("the mix does not reach the end of the block asked for".to_owned());
        }
        let asked = self
            .asked
            .take()
            .ok_or_else(|| "no timeline audio is asked for".to_owned())?;
        let block = asked.at_delivered_rate;
        let frames = usize::try_from(block.end - block.start).unwrap_or(0);
        let at_rate = |plane: &[f32]| {
            let mut output = vec![0.0; frames];
            self.resampler
                .resample(plane, self.held_start, block.start, &mut output);
            output
        };
        let mut samples = at_rate(&self.left);
        let right = at_rate(&self.right);
        Ok(match asked.channels {
            AudioChannels::Mono => {
                for (mean, right) in samples.iter_mut().zip(&right) {
                    *mean = f32::midpoint(*mean, *right);
                }
                SuppliedAudio {
                    speakers: SpeakerLayout::MONO,
                    samples,
                }
            }
            AudioChannels::Source => {
                samples.extend_from_slice(&right);
                SuppliedAudio {
                    speakers: SpeakerLayout::STEREO,
                    samples,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mix(sample: i64) -> (f32, f32) {
        let step = |modulus: i64| {
            f32::from(u16::try_from(sample.rem_euclid(modulus)).expect("small")) / 1_024.0
        };
        (step(1_000) - 0.25, 0.5 - step(617))
    }

    fn planes(span: Range<i64>) -> (Vec<f32>, Vec<f32>) {
        span.map(mix).unzip()
    }

    fn read_and_blocks_mixed(
        reader: &mut TimelineAudioRead,
        start: i64,
        frames: u32,
        channels: AudioChannels,
    ) -> (SuppliedAudio, Vec<(i64, usize)>) {
        reader.begin(start, frames, channels);
        let mut mixed = Vec::new();
        while let Some((at, count)) = reader.wanted() {
            let (left, right) = planes(at..at + i64::try_from(count).expect("count"));
            reader.push(&left, &right).expect("push");
            mixed.push((at, count));
        }
        (reader.finish().expect("finish"), mixed)
    }

    fn stereo(span: Range<i64>) -> Vec<f32> {
        let (mut left, right) = planes(span);
        left.extend(right);
        left
    }

    #[test]
    fn a_read_at_the_project_rate_is_the_mix_in_blocks_that_follow_on() {
        let mut reader = TimelineAudioRead::new(48_000, 48_000).expect("reader");
        let (first, mixed) = read_and_blocks_mixed(&mut reader, 0, 6_000, AudioChannels::Source);
        assert_eq!(first.channels(), 2);
        assert_eq!(first.samples, stereo(0..6_000));
        assert_eq!(mixed, [(0, TIMELINE_MIX_BLOCK), (4_096, 1_904)]);
        let (second, mixed) =
            read_and_blocks_mixed(&mut reader, 6_000, 1_000, AudioChannels::Source);
        assert_eq!(second.samples, stereo(6_000..7_000));
        assert_eq!(mixed, [(6_000, 1_000)]);
    }

    #[test]
    fn a_block_asked_again_is_answered_from_what_is_held() {
        let mut reader = TimelineAudioRead::new(48_000, 48_000).expect("reader");
        let (first, _) = read_and_blocks_mixed(&mut reader, 9_000, 512, AudioChannels::Source);
        let (again, mixed) = read_and_blocks_mixed(&mut reader, 9_000, 512, AudioChannels::Source);
        assert_eq!(again, first);
        assert_eq!(mixed, []);
    }

    #[test]
    fn a_read_ahead_of_what_is_held_restarts_the_mix_at_its_start() {
        let mut reader = TimelineAudioRead::new(48_000, 48_000).expect("reader");
        read_and_blocks_mixed(&mut reader, 0, 512, AudioChannels::Source);
        let (jumped, mixed) =
            read_and_blocks_mixed(&mut reader, 96_000, 512, AudioChannels::Source);
        assert_eq!(jumped.samples, stereo(96_000..96_512));
        assert_eq!(mixed, [(96_000, 512)]);
    }

    #[test]
    fn a_backward_pass_mixes_each_second_once() {
        let mut reader = TimelineAudioRead::new(48_000, 48_000).expect("reader");
        let mut mixed = Vec::new();
        let mut end = 100_000;
        while end > 0 {
            let start = (end - 1_024).max(0);
            let frames = u32::try_from(end - start).expect("frames");
            let (block, blocks) =
                read_and_blocks_mixed(&mut reader, start, frames, AudioChannels::Source);
            assert_eq!(block.samples, stereo(start..end), "block at {start}");
            mixed.extend(blocks);
            end = start;
        }
        let restarts: Vec<i64> = mixed
            .iter()
            .zip(std::iter::once(&(i64::MAX, 0)).chain(&mixed))
            .filter(|((at, _), (before, count))| {
                *at != before.saturating_add(i64::try_from(*count).expect("count"))
            })
            .map(|((at, _), _)| *at)
            .collect();
        assert_eq!(restarts, [98_976, 49_952, 1_824, 0]);
        let total: usize = mixed.iter().map(|(_, count)| count).sum();
        assert!(total < 100_000 + 4 * 1_024, "mixed {total} samples");
    }

    #[test]
    fn another_rate_is_the_resampler_of_the_mix() {
        let resampler = Resampler::new(48_000, 16_000).expect("resampler");
        let (left, right) = planes(0..48_000);
        let mut expected = (vec![0.0; 16_000], vec![0.0; 16_000]);
        resampler.resample(&left, 0, 0, &mut expected.0);
        resampler.resample(&right, 0, 0, &mut expected.1);
        let mut reader = TimelineAudioRead::new(48_000, 16_000).expect("reader");
        for (start, frames) in [(0, 1_024), (1_024, 1_024), (2_048, 700), (9_000, 1_024)] {
            let (block, _) =
                read_and_blocks_mixed(&mut reader, start, frames, AudioChannels::Source);
            let at = usize::try_from(start).expect("start");
            let count = usize::try_from(frames).expect("frames");
            assert_eq!(block.samples[..count], expected.0[at..at + count]);
            assert_eq!(block.samples[count..], expected.1[at..at + count]);
        }
    }

    #[test]
    fn a_mono_need_is_the_mean_of_left_and_right() {
        for rate in [48_000, 44_100] {
            let mut reader = TimelineAudioRead::new(48_000, rate).expect("reader");
            let (both, _) = read_and_blocks_mixed(&mut reader, 2_000, 300, AudioChannels::Source);
            let (mono, _) = read_and_blocks_mixed(&mut reader, 2_000, 300, AudioChannels::Mono);
            assert_eq!(mono.channels(), 1);
            let mean: Vec<f32> = (0..300)
                .map(|at| f32::midpoint(both.samples[at], both.samples[300 + at]))
                .collect();
            assert_eq!(mono.samples, mean);
        }
    }

    #[test]
    fn nothing_is_mixed_before_timeline_zero() {
        let mut reader = TimelineAudioRead::new(48_000, 16_000).expect("reader");
        let (_, mixed) = read_and_blocks_mixed(&mut reader, 0, 64, AudioChannels::Mono);
        assert_eq!(mixed.first().map(|(at, _)| *at), Some(0));
    }

    #[test]
    fn a_block_of_another_length_than_wanted_is_refused() {
        let mut reader = TimelineAudioRead::new(48_000, 48_000).expect("reader");
        assert!(reader.push(&[0.0], &[0.0]).is_err());
        assert!(reader.finish().is_err());
        reader.begin(0, 64, AudioChannels::Mono);
        assert!(reader.push(&[0.0; 63], &[0.0; 63]).is_err());
        assert!(reader.finish().is_err());
        reader.push(&[0.0; 64], &[0.0; 64]).expect("push");
        assert_eq!(reader.finish().expect("finish").samples, [0.0; 64]);
    }
}
