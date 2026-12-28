use std::cell::Cell;
use std::rc::Rc;

use alpha2_media::{
    ChromaLocation, DecodeResult, Orientation, PixelFormat, Plane, SampleAspectRatio, StreamInfo,
};

use super::*;

const RATE: u32 = 48_000;
const SECOND: i64 = 120_000;
const FRAME: i64 = SECOND / 30;

#[derive(Clone, Default)]
struct Counts {
    seeks: Rc<Cell<u32>>,
    decoded: Rc<Cell<usize>>,
}

struct Pictures {
    pts: Vec<i64>,
    slack: i64,
    bytes: usize,
    next: usize,
    counts: Counts,
}

impl Pictures {
    fn frame(&mut self, at: usize) -> DecodeEvent {
        self.next = at + 1;
        self.counts.decoded.set(self.counts.decoded.get() + 1);
        DecodeEvent::Video(DecodedVideoFrame {
            pts: MediaTime(self.pts[at]),
            dts: None,
            duration: None,
            visible_rect: alpha2_media::Rect {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
            sample_aspect_ratio: SampleAspectRatio { num: 1, den: 1 },
            orientation: Orientation::default(),
            pixel_format: PixelFormat::Rgba8,
            chroma_location: ChromaLocation::Left,
            color: None,
            planes: vec![Plane {
                bytes: vec![0; self.bytes].into(),
                stride: 8,
                width: 2,
                height: 2,
            }],
        })
    }
}

impl Decoder for Pictures {
    fn streams(&self) -> &[StreamInfo] {
        &[]
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        Ok(())
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        _cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        self.counts.seeks.set(self.counts.seeks.get() + 1);
        let event = self.frame(shown_at(&self.pts, request.time.ticks() + self.slack));
        Ok(DecodeResult { request, event })
    }

    fn decode_next(&mut self, _cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        if self.next >= self.pts.len() {
            return Ok(DecodeEvent::EndOfStream);
        }
        let at = self.next;
        Ok(self.frame(at))
    }
}

fn shown_at(pts: &[i64], time: i64) -> usize {
    pts.iter().rposition(|pts| *pts <= time).unwrap_or(0)
}

fn reader(pts: &[i64], slack: i64, bytes: usize) -> (VideoReader<Pictures>, Counts) {
    let counts = Counts::default();
    let decoder = Pictures {
        pts: pts.to_vec(),
        slack,
        bytes,
        next: 0,
        counts: counts.clone(),
    };
    let source = SourceId::new("s").unwrap();
    let reader = VideoReader::new(decoder, source, MediaTime(slack), CancelToken::default());
    (reader, counts)
}

fn grid(
    reader: &mut VideoReader<Pictures>,
    times: impl IntoIterator<Item = i64>,
    direction: Direction,
) {
    for time in times {
        let shown = reader
            .frame(FrameFrom::Start(MediaTime(time)), direction)
            .unwrap()
            .unwrap();
        let pts = &reader.decoder.pts;
        let expected = pts[shown_at(pts, time + reader.slack.ticks())];
        assert_eq!(shown.pts.ticks(), expected, "the picture at {time}");
    }
}

fn whole_pass(reader: &mut VideoReader<Pictures>, start: i64, direction: Direction) -> Vec<i64> {
    let mut from = FrameFrom::Start(MediaTime(start));
    let mut seen = Vec::new();
    while let Some(frame) = reader.frame(from, direction).unwrap() {
        seen.push(frame.pts.ticks());
        from = FrameFrom::After(frame.pts);
    }
    seen
}

fn ten_a_second(seconds: i64) -> impl DoubleEndedIterator<Item = i64> {
    (0..seconds * 10).map(|sample| sample * 12_000)
}

fn steady(frames: i64) -> Vec<i64> {
    (0..frames).map(|frame| frame * FRAME).collect()
}

#[test]
fn a_held_picture_is_not_sought_again_for_every_sample() {
    let (mut control, counts) = reader(&steady(70 * 30), 0, 1);
    grid(&mut control, ten_a_second(70), Direction::Forward);
    assert_eq!(counts.seeks.get(), 1);

    let mut slides = steady(60 * 30);
    slides.extend(steady(10 * 30).iter().map(|pts| 120 * SECOND + pts));
    let (mut held, counts) = reader(&slides, 0, 1);
    grid(&mut held, ten_a_second(130), Direction::Forward);
    assert_eq!(counts.seeks.get(), 1);
    assert!(counts.decoded.get() <= slides.len());

    let (mut last, counts) = reader(&steady(60), 0, 1);
    grid(&mut last, ten_a_second(12), Direction::Forward);
    assert_eq!((counts.seeks.get(), counts.decoded.get()), (1, 60));
}

#[test]
fn a_step_over_a_long_stretch_seeks_there() {
    let (mut reader, counts) = reader(&steady(3_000), 0, 1);
    grid(&mut reader, [0, 60 * SECOND], Direction::Forward);
    assert_eq!((counts.seeks.get(), counts.decoded.get()), (2, 3));
}

#[test]
fn a_whole_pass_reads_every_picture_in_either_direction() {
    let pts = steady(300);
    let (mut forward, counts) = reader(&pts, 0, 1);
    assert_eq!(whole_pass(&mut forward, 0, Direction::Forward), pts);
    assert_eq!((counts.seeks.get(), counts.decoded.get()), (1, 300));

    let backward: Vec<i64> = pts.iter().rev().copied().collect();
    let (mut reader, counts) = reader(&pts, 0, 1);
    assert_eq!(
        whole_pass(&mut reader, 10 * SECOND, Direction::Backward),
        backward
    );
    assert!(counts.seeks.get() <= 11, "{} seeks", counts.seeks.get());
}

#[test]
fn a_gridded_backward_pass_decodes_each_stretch_once() {
    let pts = steady(300);
    let (mut reader, counts) = reader(&pts, 0, 1);
    grid(&mut reader, ten_a_second(10).rev(), Direction::Backward);
    assert!(counts.seeks.get() <= 11, "{} seeks", counts.seeks.get());
    assert!(
        counts.decoded.get() <= 2 * pts.len(),
        "{}",
        counts.decoded.get()
    );
}

#[test]
fn pictures_over_the_window_are_decoded_again_when_the_pass_reaches_them() {
    let pts = steady(30);
    let (mut reader, counts) = reader(&pts, 0, 32 << 20);
    let backward: Vec<i64> = pts.iter().rev().copied().collect();
    assert_eq!(
        whole_pass(&mut reader, SECOND, Direction::Backward),
        backward
    );
    assert!(
        (5..12).contains(&counts.seeks.get()),
        "{} seeks",
        counts.seeks.get()
    );
}

#[test]
fn a_later_backward_pass_is_not_answered_from_the_window() {
    let (mut reader, _) = reader(&steady(90), 0, 1);
    grid(
        &mut reader,
        [SECOND, 3 * SECOND, 2 * SECOND],
        Direction::Backward,
    );
}

#[test]
fn a_picture_stored_within_the_slack_after_a_time_is_shown_at_it_however_it_is_reached() {
    let rounded_up: Vec<i64> = steady(30).iter().map(|pts| pts + pts.min(&30)).collect();
    let times = || (0..30).map(|frame| frame * FRAME);
    let (mut forward, _) = reader(&rounded_up, 61, 1);
    grid(&mut forward, times(), Direction::Forward);
    let (mut backward, _) = reader(&rounded_up, 61, 1);
    grid(&mut backward, times().rev(), Direction::Backward);
}

#[test]
fn times_before_the_first_picture_show_it_without_a_seek_for_each() {
    let pts = [80_000, 84_000];
    for direction in [Direction::Forward, Direction::Backward] {
        let mut times = [0, 12_000, 24_000, 36_000];
        if direction == Direction::Backward {
            times.reverse();
        }
        let (mut reader, counts) = reader(&pts, 0, 1);
        grid(&mut reader, times, direction);
        assert!(counts.seeks.get() <= 2, "{} seeks", counts.seeks.get());
        let before = FrameFrom::After(MediaTime(pts[0]));
        assert!(reader.frame(before, Direction::Backward).unwrap().is_none());
    }
}

struct StereoDecoder {
    sound: Range<i64>,
    next: i64,
    seeks: Rc<Cell<u32>>,
}

impl StereoDecoder {
    fn block(&mut self) -> DecodeEvent {
        let start = self.next;
        self.next = (start - start.rem_euclid(480) + 480).min(self.sound.end);
        let frames = usize::try_from(self.next - start).unwrap();
        DecodeEvent::Audio(AudioBlock {
            start_sample: start,
            sample_rate: RATE,
            speakers: SpeakerLayout::STEREO,
            channels: vec![vec![0.5; frames]; 2],
        })
    }
}

impl Decoder for StereoDecoder {
    fn streams(&self) -> &[StreamInfo] {
        &[]
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        Ok(())
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        _cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        self.seeks.set(self.seeks.get() + 1);
        let sample = request.time.ticks() * i64::from(RATE) / SECOND;
        if sample >= self.sound.end {
            return Err(DecodeError::OutOfRange);
        }
        self.next = sample.max(self.sound.start);
        let event = self.block();
        Ok(DecodeResult { request, event })
    }

    fn decode_next(&mut self, _cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        if self.next >= self.sound.end {
            return Ok(DecodeEvent::EndOfStream);
        }
        Ok(self.block())
    }
}

fn seeks_of_checked_reads(sound: Range<i64>, blocks: Range<i64>) -> u32 {
    let seeks = Rc::new(Cell::new(0));
    let decoder = StereoDecoder {
        sound: sound.clone(),
        next: 0,
        seeks: Rc::clone(&seeks),
    };
    let source = SourceId::new("s").unwrap();
    let mut reader = AudioReader::new(decoder, source, RATE, CancelToken::default());
    for block in blocks {
        let start = block * 480;
        let given = reader.block(start, 480, AudioChannels::Source).unwrap();
        assert_eq!(given.channels(), 2, "block {block}");
        let expected = (start..start + 480)
            .map(|sample| if sound.contains(&sample) { 0.5 } else { 0.0 })
            .collect::<Vec<f32>>();
        assert_eq!(
            given.samples,
            [expected.clone(), expected].concat(),
            "block {block}"
        );
    }
    seeks.get()
}

#[test]
fn blocks_past_the_sound_keep_the_channels_of_the_source() {
    assert_eq!(seeks_of_checked_reads(0..48_000, 0..100), 1);
    assert_eq!(seeks_of_checked_reads(0..24_100, 0..100), 1);
}

#[test]
fn a_read_wholly_past_the_sound_has_the_channels_of_the_source() {
    assert_eq!(seeks_of_checked_reads(0..24_000, 60..100), 2);
}

#[test]
fn blocks_before_a_late_sound_seek_once() {
    assert_eq!(seeks_of_checked_reads(24_100..48_000, 0..100), 1);
}
