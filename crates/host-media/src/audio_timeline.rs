//! Decoded source audio placed where its timestamps say, and resampled to the project rate on
//! demand by `alpha2_audio::Resampler`.
//!
//! The source is its samples at their positions and silence elsewhere, so a seeking decoder and a
//! straight-through one give the same output, gaps included.

use std::collections::VecDeque;

use alpha2_audio::Resampler;
use alpha2_media::DecodeError;

/// The most project-rate samples resampled in one step, bounding the scratch copy they read.
const STEP_SAMPLES: usize = 4_096;

struct Piece {
    /// Source index, at the segment's rate, of `planes[*][0]`.
    start: i64,
    planes: Vec<VecDeque<f32>>,
}

impl Piece {
    fn len(&self) -> i64 {
        i64::try_from(self.planes.first().map_or(0, VecDeque::len)).unwrap_or(i64::MAX)
    }

    fn end(&self) -> i64 {
        self.start.saturating_add(self.len())
    }

    fn copy_into(&self, channel: usize, first: i64, output: &mut [f32]) {
        let last = first.saturating_add(i64::try_from(output.len()).unwrap_or(i64::MAX));
        let from = self.start.max(first);
        let index = |position: i64, start: i64| usize::try_from(position - start).unwrap_or(0);
        let count = index(self.end().min(last), from);
        let skip = index(from, self.start);
        let output = &mut output[index(from, first)..][..count];
        let (head, tail) = self.planes[channel].as_slices();
        let of_head = head.len().saturating_sub(skip).min(count);
        let (first, second) = output.split_at_mut(of_head);
        if of_head > 0 {
            first.copy_from_slice(&head[skip..][..of_head]);
        }
        let skip = skip.saturating_sub(head.len());
        second.copy_from_slice(&tail[skip..][..second.len()]);
    }
}

/// Source audio at one rate: pieces in order, silence between them.
struct Segment {
    resampler: Resampler,
    pieces: VecDeque<Piece>,
    /// No sample follows the last piece: the source is silent after it.
    ended: bool,
}

impl Segment {
    fn start(&self) -> i64 {
        self.pieces.front().map_or(0, |piece| piece.start)
    }

    fn end(&self) -> i64 {
        self.pieces.back().map_or(0, Piece::end)
    }

    fn first_output(&self) -> i64 {
        self.resampler.target_at_or_after(self.start())
    }

    /// The output sample after the last one this segment can give now.
    fn output_limit(&self) -> i64 {
        if self.ended {
            self.resampler.target_at_or_after(self.end())
        } else {
            self.resampler.target_known_before(self.end())
        }
    }

    fn resample(&self, channel: usize, first: i64, output: &mut [f32]) {
        let last = first + i64::try_from(output.len()).unwrap_or(i64::MAX);
        let span = self.resampler.source_span(first..last);
        let overlapping = self
            .pieces
            .iter()
            .filter(|piece| piece.start < span.end && piece.end() > span.start);
        if self.resampler.is_identity() {
            output.fill(0.0);
            for piece in overlapping {
                piece.copy_into(channel, span.start, output);
            }
            return;
        }
        let mut scratch = None::<Vec<f32>>;
        for piece in overlapping {
            let scratch = scratch.get_or_insert_with(|| {
                vec![0.0; usize::try_from(span.end - span.start).unwrap_or(0)]
            });
            piece.copy_into(channel, span.start, scratch);
        }
        match scratch {
            Some(scratch) => self.resampler.resample(&scratch, span.start, first, output),
            // Nothing decoded covers these outputs, so the source is silent there.
            None => output.fill(0.0),
        }
    }

    /// Drops samples no output from `next` on reads.
    fn discard_before(&mut self, next: i64) {
        let keep = self.resampler.source_span(next..next + 1).start;
        while self.pieces.len() > 1 && self.pieces[0].end() <= keep {
            self.pieces.pop_front();
        }
        if let Some(piece) = self.pieces.front_mut() {
            let drop = usize::try_from(keep.min(piece.end()) - piece.start).unwrap_or(0);
            if drop > 0 {
                for plane in &mut piece.planes {
                    plane.drain(..drop);
                }
                piece.start += i64::try_from(drop).unwrap_or(0);
            }
        }
    }
}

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

/// Places one source's decoded audio by timestamp, leaving gaps silent, and resamples it to the
/// target rate.
pub struct SourceTimeline {
    target_rate: u32,
    channels: usize,
    segments: VecDeque<Segment>,
    spare: Option<Box<Resampler>>,
    /// The next output sample [`produce`](Self::produce) gives; `None` until a sample is placed.
    next: Option<i64>,
    /// No output before this one is given: a seek's target.
    first: Option<i64>,
    peak_held: usize,
}

impl SourceTimeline {
    /// A timeline producing `channels` planes at `target_rate`, giving no output before sample
    /// `first` when set.
    #[must_use]
    pub fn new(target_rate: u32, channels: usize, first: Option<i64>) -> Self {
        Self {
            target_rate,
            channels,
            segments: VecDeque::new(),
            spare: None,
            next: None,
            first,
            peak_held: 0,
        }
    }

    /// Forgets every sample, as a new timeline of `channels` planes that gives no output before
    /// sample `first` when set. The rate converter is kept for a source that goes on at its rate.
    pub fn restart(&mut self, channels: usize, first: Option<i64>) {
        let spare = self
            .segments
            .pop_back()
            .map(|segment| Box::new(segment.resampler))
            .or_else(|| self.spare.take());
        *self = Self {
            spare,
            ..Self::new(self.target_rate, channels, first)
        };
    }

    /// The most source samples per channel held at once so far.
    #[must_use]
    pub const fn peak_held(&self) -> usize {
        self.peak_held
    }

    /// Where a sample at `rate` continuing the last placed one would sit;
    /// `None` before any placement.
    #[must_use]
    pub fn expected(&self, rate: u32) -> Option<i64> {
        let segment = self.segments.back()?;
        let end = segment.end();
        let from = segment.resampler.source_rate();
        if from == rate {
            return Some(end);
        }
        let scaled = i128::from(end) * i128::from(rate);
        let rounded = (scaled * 2 + i128::from(from)).div_euclid(i128::from(from) * 2);
        i64::try_from(rounded).ok()
    }

    /// The output sample at or after source sample `source` at `rate`.
    #[must_use]
    pub fn output_at(&self, rate: u32, source: i64) -> i64 {
        let scaled = i128::from(source) * i128::from(self.target_rate);
        let rate = i128::from(rate);
        let quotient = scaled.div_euclid(rate) + i128::from(scaled.rem_euclid(rate) != 0);
        i64::try_from(quotient).unwrap_or(i64::MAX)
    }

    /// Places `planes`, decoded at `rate`, from source sample `at`, which is never before
    /// [`expected`](Self::expected) (the caller drops overlaps). `at` comes from a timestamp that
    /// passed [`audio_timestamp_in_range`](crate::recovery::audio_timestamp_in_range).
    ///
    /// # Errors
    /// A rate the resampler cannot take, or planes of the wrong shape.
    ///
    /// # Panics
    /// Never: a segment exists once the placement starts one.
    pub fn place(&mut self, rate: u32, at: i64, planes: Vec<Vec<f32>>) -> Result<(), DecodeError> {
        if planes.len() != self.channels
            || planes.iter().any(|plane| plane.len() != planes[0].len())
        {
            return Err(DecodeError::Adapter(
                "decoded audio has the wrong channel shape".into(),
            ));
        }
        if planes[0].is_empty() {
            return Ok(());
        }
        let continues = self
            .segments
            .back()
            .is_some_and(|segment| !segment.ended && segment.resampler.source_rate() == rate);
        if !continues {
            if let Some(segment) = self.segments.back_mut() {
                segment.ended = true;
            }
            let resampler = match self.spare.take() {
                Some(spare) if spare.source_rate() == rate => *spare,
                _ => Resampler::new(rate, self.target_rate)
                    .map_err(|error| DecodeError::Unsupported(error.to_string()))?,
            };
            self.segments.push_back(Segment {
                resampler,
                pieces: VecDeque::new(),
                ended: false,
            });
        }
        let segment = self
            .segments
            .back_mut()
            .expect("a segment was just ensured");
        let planes = planes.into_iter().map(VecDeque::from);
        match segment.pieces.back_mut() {
            Some(piece) if piece.end() == at => {
                for (plane, more) in piece.planes.iter_mut().zip(planes) {
                    plane.extend(more);
                }
            }
            Some(piece) if piece.end() > at => {
                return Err(DecodeError::Adapter(
                    "decoded audio overlaps the samples before it".into(),
                ));
            }
            _ => segment.pieces.push_back(Piece {
                start: at,
                planes: planes.collect(),
            }),
        }
        if self.next.is_none() {
            let start = self.segments[0].first_output();
            self.next = Some(self.first.map_or(start, |first| first.max(start)));
        }
        {
            let held = self
                .segments
                .iter()
                .flat_map(|segment| &segment.pieces)
                .map(|piece| piece.planes.first().map_or(0, VecDeque::len))
                .sum::<usize>();
            self.peak_held = self.peak_held.max(held);
        }
        Ok(())
    }

    /// No sample follows the ones placed.
    pub fn finish(&mut self) {
        if let Some(segment) = self.segments.back_mut() {
            segment.ended = true;
        }
    }

    /// Whether [`finish`](Self::finish) was called and every output given.
    #[must_use]
    pub fn finished(&self) -> bool {
        self.segments.back().is_none_or(|segment| segment.ended)
    }

    /// Appends up to `wanted` output samples to `output` (one deque per channel), returning the
    /// first index and count. Fewer, or none, until more source is placed.
    pub fn produce(&mut self, output: &mut [VecDeque<f32>], wanted: usize) -> Option<(i64, usize)> {
        let mut next = self.next?;
        let start = next;
        let mut given = 0;
        let mut step = vec![0.0; STEP_SAMPLES.min(wanted)];
        while given < wanted {
            let Some(segment) = self.segments.front() else {
                break;
            };
            // A later segment may start after a gap of silence.
            let first = segment.first_output();
            if next < first {
                let count = usize::try_from(first - next)
                    .unwrap_or(usize::MAX)
                    .min(wanted - given);
                for plane in output.iter_mut() {
                    plane.extend(std::iter::repeat_n(0.0, count));
                }
                next += i64::try_from(count).unwrap_or(i64::MAX);
                given += count;
                continue;
            }
            let limit = segment.output_limit();
            if next >= limit {
                if segment.ended && self.segments.len() > 1 {
                    self.segments.pop_front();
                    continue;
                }
                // Nothing placed reaches `next` yet (a far seek target): drop what no output
                // reads so memory stays bounded.
                if let Some(segment) = self.segments.front_mut() {
                    segment.discard_before(next);
                }
                break;
            }
            let count = usize::try_from(limit - next)
                .unwrap_or(usize::MAX)
                .min(wanted - given)
                .min(STEP_SAMPLES);
            let step = &mut step[..count];
            for (channel, plane) in output.iter_mut().enumerate() {
                segment.resample(channel, next, step);
                plane.extend(step.iter().copied());
            }
            next += i64::try_from(count).unwrap_or(i64::MAX);
            given += count;
            if let Some(segment) = self.segments.front_mut() {
                segment.discard_before(next);
            }
        }
        self.next = Some(next);
        (given > 0).then_some((start, given))
    }
}

#[cfg(test)]
mod tests {
    use super::{SourceTimeline, continues};
    use std::collections::VecDeque;

    #[test]
    fn a_chunk_continues_strictly_within_its_tolerance() {
        let cases = [
            (1_024, 0, 1_024, false),
            (1_023, 0, 1_024, true),
            (-1_024, 0, 1_024, false),
            (-1_023, 0, 1_024, true),
            (95, 0, 1, true),
            (96, 0, 1, false),
            (-95, 0, 1, true),
            (19, 0, 0, true),
        ];
        for (at, expected, frames, continuing) in cases {
            assert_eq!(
                continues(at, expected, frames, 48_000, 1),
                continuing,
                "at {at}, expected {expected}, {frames} frames"
            );
        }
        assert!(continues(1_999, 0, 1, 48_000, 1_000));
        assert!(!continues(2_000, 0, 1, 48_000, 1_000));
    }

    #[test]
    fn extreme_positions_and_rates_do_not_overflow() {
        assert!(!continues(i64::MIN, i64::MAX, i64::MAX, u32::MAX, i64::MAX));
        assert!(!continues(i64::MAX, i64::MIN, i64::MIN, u32::MAX, i64::MIN));
        assert!(!continues(i64::MAX, 0, i64::MAX, u32::MAX, i64::MAX));
        assert!(continues(i64::MAX - 1, i64::MAX, 0, u32::MAX, 0));
        assert!(continues(i64::MIN + 1, i64::MIN, -5, 48_000, -5));
        assert!(continues(0, i64::MAX / 2, 0, 0, i64::MAX));
    }

    #[test]
    fn a_restarted_timeline_gives_the_samples_of_a_new_one() {
        let chunk = |from: i64| {
            let planes = (from..from + 5_000)
                .map(|n| f32::from(i8::try_from(n * 7 % 97).expect("small")))
                .collect();
            vec![planes]
        };
        for (before, after) in [(44_100, 44_100), (44_100, 48_000), (48_000, 48_000)] {
            let mut restarted = SourceTimeline::new(48_000, 1, None);
            restarted.place(before, 0, chunk(0)).expect("placed");
            drain(&mut restarted);
            restarted.restart(1, Some(12_345));
            restarted.restart(1, Some(12_345));
            let mut fresh = SourceTimeline::new(48_000, 1, Some(12_345));
            for timeline in [&mut restarted, &mut fresh] {
                timeline
                    .place(after, 10_000, chunk(10_000))
                    .expect("placed");
                timeline.finish();
            }
            assert_eq!(drain(&mut restarted), drain(&mut fresh), "{after}");
        }
    }

    fn drain(timeline: &mut SourceTimeline) -> (i64, Vec<f32>) {
        let mut output = vec![VecDeque::new()];
        let mut start = None;
        while let Some((first, _)) = timeline.produce(&mut output, 1_000) {
            start.get_or_insert(first);
        }
        (start.unwrap_or(0), output.remove(0).into())
    }

    /// The output is the same however the source arrives or is read.
    #[test]
    fn output_does_not_depend_on_how_frames_or_reads_split() {
        let source: Vec<f32> = (0..9_000_u16).map(|n| f32::from(n % 97) / 97.0).collect();
        let mut whole = SourceTimeline::new(48_000, 1, None);
        whole
            .place(44_100, 100, vec![source.clone()])
            .expect("place");
        whole.finish();
        let expected = drain(&mut whole);
        let mut split = SourceTimeline::new(48_000, 1, None);
        let mut output = vec![VecDeque::new()];
        let mut start = None;
        for (index, chunk) in source.chunks(1_024).enumerate() {
            let at = 100 + i64::try_from(index * 1_024).expect("small");
            split
                .place(44_100, at, vec![chunk.to_vec()])
                .expect("place");
            while let Some((first, _)) = split.produce(&mut output, 37) {
                start.get_or_insert(first);
            }
        }
        split.finish();
        while let Some((first, _)) = split.produce(&mut output, 37) {
            start.get_or_insert(first);
        }
        assert_eq!(
            (start.expect("output"), Vec::from(output.remove(0))),
            expected
        );
        // 100 samples at 44.1 kHz end before output sample 109 at 48 kHz; 9,100 before 9,905.
        assert_eq!(expected.0, 109);
        assert_eq!(
            expected.0 + i64::try_from(expected.1.len()).expect("small"),
            9_905
        );
    }

    /// A rate change continues at the new rate's first sample position, with silence between.
    #[test]
    #[allow(clippy::float_cmp)]
    fn a_rate_change_starts_a_new_segment_after_silence() {
        let mut timeline = SourceTimeline::new(48_000, 1, None);
        timeline
            .place(48_000, 0, vec![vec![0.5; 4_800]])
            .expect("place");
        assert_eq!(timeline.expected(24_000), Some(2_400));
        timeline
            .place(24_000, 2_500, vec![vec![0.25; 2_400]])
            .expect("place");
        timeline.finish();
        let (start, samples) = drain(&mut timeline);
        assert_eq!(start, 0);
        assert_eq!(samples.len(), 9_800);
        assert!(samples[..4_800].iter().all(|sample| *sample == 0.5));
        assert!(samples[4_800..5_000].iter().all(|sample| *sample == 0.0));
        assert!(
            samples[5_100..9_700]
                .iter()
                .all(|sample| (sample - 0.25).abs() < 1e-6)
        );
    }

    #[test]
    fn a_seek_target_is_the_first_output() {
        let mut timeline = SourceTimeline::new(48_000, 1, Some(1_000));
        timeline
            .place(48_000, 0, vec![vec![0.5; 2_000]])
            .expect("place");
        timeline.finish();
        let (start, samples) = drain(&mut timeline);
        assert_eq!((start, samples.len()), (1_000, 1_000));
        let mut timeline = SourceTimeline::new(48_000, 1, Some(10));
        timeline
            .place(48_000, 500, vec![vec![0.5; 100]])
            .expect("place");
        timeline.finish();
        assert_eq!(drain(&mut timeline).0, 500);
    }
}
