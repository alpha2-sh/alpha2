use std::cell::Cell;
use std::rc::Rc;
use std::sync::LazyLock;

use alpha2_media::{
    ChromaLocation, DecodeResult, Orientation, PixelFormat, Plane, SampleAspectRatio, StreamInfo,
    StreamKind, YuvFormat,
};

use super::*;

static RENDERER: LazyLock<CpuRenderer> = LazyLock::new(|| CpuRenderer::new(1));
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
    size: (u32, u32),
    keyframe_every: usize,
    streams: Vec<StreamInfo>,
    next: usize,
    decoded_to: usize,
    counts: Counts,
}

impl Pictures {
    fn new(pts: &[i64], slack: i64) -> Self {
        Self {
            pts: pts.to_vec(),
            slack,
            size: (2, 2),
            keyframe_every: 1,
            streams: Vec::new(),
            next: 0,
            decoded_to: 0,
            counts: Counts::default(),
        }
    }

    fn declared(pts: &[i64], size: (u32, u32), keyframe_every: usize) -> Self {
        Self {
            size,
            keyframe_every,
            streams: vec![StreamInfo {
                index: 0,
                kind: StreamKind::Video,
                codec: "h264".to_owned(),
                duration: None,
                dimensions: Some(size),
                container_crop: alpha2_media::ContainerCrop::default(),
                frame_rate: Some(FrameRate::new(30, 1).unwrap()),
                sample_rate: None,
                channels: None,
                orientation: Orientation::default(),
                sample_aspect_ratio: SampleAspectRatio::default(),
                color: None,
                frame_bytes: None,
                alpha: alpha2_media::StreamAlpha::Opaque,
                language: None,
                title: None,
            }],
            ..Self::new(pts, 0)
        }
    }

    fn frame(&mut self, at: usize) -> DecodeEvent {
        self.next = at + 1;
        self.counts
            .decoded
            .set(self.counts.decoded.get() + (at + 1).saturating_sub(self.decoded_to));
        self.decoded_to = self.decoded_to.max(at + 1);
        let (width, height) = self.size;
        let plane = |width: u32, height: u32, step: usize| Plane {
            bytes: (0..(width * height) as usize)
                .map(|pixel| u8::try_from(16 + (pixel * step + at * 7) % 200).unwrap())
                .collect::<Vec<u8>>()
                .into(),
            stride: width,
            width,
            height,
        };
        DecodeEvent::Video(DecodedVideoFrame {
            pts: MediaTime(self.pts[at]),
            dts: None,
            duration: None,
            visible_rect: alpha2_media::Rect {
                x: 0,
                y: 0,
                width,
                height,
            },
            sample_aspect_ratio: SampleAspectRatio { num: 1, den: 1 },
            orientation: Orientation::default(),
            pixel_format: PixelFormat::Yuv(YuvFormat::I420),
            chroma_location: ChromaLocation::Left,
            color: None,
            planes: vec![
                plane(width, height, 3),
                plane(width.div_ceil(2), height.div_ceil(2), 5),
                plane(width.div_ceil(2), height.div_ceil(2), 11),
            ],
        })
    }
}

impl Decoder for Pictures {
    fn streams(&self) -> &[StreamInfo] {
        &self.streams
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
        let at = shown_at(&self.pts, request.time.ticks() + self.slack);
        self.decoded_to = at - at % self.keyframe_every;
        let event = self.frame(at);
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

fn whole(grid: Option<FrameRate>) -> SourceReads {
    SourceReads {
        range: TimeRange::new(MediaTime(0), MediaTime(200 * SECOND)).unwrap(),
        grid,
    }
}

fn reader_of(decoder: Pictures, reads: SourceReads) -> VideoReader<Pictures> {
    let source = SourceId::new("s").unwrap();
    let slack = MediaTime(decoder.slack);
    VideoReader::new(decoder, source, slack, reads, CancelToken::default())
}

fn reader(pts: &[i64], slack: i64) -> (VideoReader<Pictures>, Counts) {
    let decoder = Pictures::new(pts, slack);
    let counts = decoder.counts.clone();
    (reader_of(decoder, whole(None)), counts)
}

fn picture(
    reader: &mut VideoReader<Pictures>,
    from: FrameFrom,
    direction: Direction,
    size: u32,
) -> Option<SuppliedFrame> {
    reader
        .frame(from, direction, size, &RENDERER, None)
        .unwrap()
}

fn grid(
    reader: &mut VideoReader<Pictures>,
    times: impl IntoIterator<Item = i64>,
    direction: Direction,
) -> Vec<SuppliedFrame> {
    grid_at(reader, times, direction, 2)
}

fn grid_at(
    reader: &mut VideoReader<Pictures>,
    times: impl IntoIterator<Item = i64>,
    direction: Direction,
    size: u32,
) -> Vec<SuppliedFrame> {
    let mut given = Vec::new();
    for time in times {
        let shown = picture(reader, FrameFrom::Start(MediaTime(time)), direction, size).unwrap();
        let pts = &reader.decoder.pts;
        let expected = pts[shown_at(pts, time + reader.slack.ticks())];
        assert_eq!(shown.pts.ticks(), expected, "the picture at {time}");
        given.push(shown);
    }
    given
}

fn pictures_of_a_pass(
    reader: &mut VideoReader<Pictures>,
    start: i64,
    direction: Direction,
    size: u32,
) -> Vec<SuppliedFrame> {
    let mut from = FrameFrom::Start(MediaTime(start));
    let mut seen = Vec::new();
    while let Some(frame) = picture(reader, from, direction, size) {
        from = FrameFrom::After(frame.pts);
        seen.push(frame);
    }
    seen
}

fn whole_pass(reader: &mut VideoReader<Pictures>, start: i64, direction: Direction) -> Vec<i64> {
    pictures_of_a_pass(reader, start, direction, 2)
        .iter()
        .map(|frame| frame.pts.ticks())
        .collect()
}

fn ten_a_second(seconds: i64) -> impl DoubleEndedIterator<Item = i64> {
    (0..seconds * 10).map(|sample| sample * 12_000)
}

fn steady(frames: i64) -> Vec<i64> {
    (0..frames).map(|frame| frame * FRAME).collect()
}

#[test]
fn a_held_picture_is_not_sought_again_for_every_sample() {
    let (mut control, counts) = reader(&steady(70 * 30), 0);
    grid(&mut control, ten_a_second(70), Direction::Forward);
    assert_eq!(counts.seeks.get(), 1);

    let mut slides = steady(60 * 30);
    slides.extend(steady(10 * 30).iter().map(|pts| 120 * SECOND + pts));
    let (mut held, counts) = reader(&slides, 0);
    grid(&mut held, ten_a_second(130), Direction::Forward);
    assert_eq!(counts.seeks.get(), 1);
    assert!(counts.decoded.get() <= slides.len());

    let (mut last, counts) = reader(&steady(60), 0);
    grid(&mut last, ten_a_second(12), Direction::Forward);
    assert_eq!((counts.seeks.get(), counts.decoded.get()), (1, 60));
}

#[test]
fn a_step_over_a_long_stretch_seeks_there() {
    let (mut reader, counts) = reader(&steady(3_000), 0);
    grid(&mut reader, [0, 60 * SECOND], Direction::Forward);
    assert_eq!((counts.seeks.get(), counts.decoded.get()), (2, 3));
}

#[test]
fn a_whole_pass_reads_every_picture_in_either_direction() {
    let pts = steady(300);
    let (mut forward, counts) = reader(&pts, 0);
    assert_eq!(whole_pass(&mut forward, 0, Direction::Forward), pts);
    assert_eq!((counts.seeks.get(), counts.decoded.get()), (1, 300));

    let backward: Vec<i64> = pts.iter().rev().copied().collect();
    let (mut reader, counts) = reader(&pts, 0);
    assert_eq!(
        whole_pass(&mut reader, 10 * SECOND, Direction::Backward),
        backward
    );
    assert!(counts.seeks.get() <= 11, "{} seeks", counts.seeks.get());
}

#[test]
fn a_gridded_backward_pass_decodes_each_stretch_once() {
    let pts = steady(300);
    let (mut reader, counts) = reader(&pts, 0);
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
    let (mut reader, counts) = reader(&pts, 0);
    reader.window_budget = 4 * (4 + 1 + 1);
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
    let (mut reader, _) = reader(&steady(90), 0);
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
    let (mut forward, _) = reader(&rounded_up, 61);
    grid(&mut forward, times(), Direction::Forward);
    let (mut backward, _) = reader(&rounded_up, 61);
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
        let (mut reader, counts) = reader(&pts, 0);
        grid(&mut reader, times, direction);
        assert!(counts.seeks.get() <= 2, "{} seeks", counts.seeks.get());
        let before = FrameFrom::After(MediaTime(pts[0]));
        assert!(picture(&mut reader, before, Direction::Backward, 2).is_none());
    }
}

const SCALE: u32 = 32;

fn scaled_down(size: (u32, u32), reads: SourceReads) -> (VideoReader<Pictures>, Counts) {
    let decoder = Pictures::declared(&steady(250), (size.0 / SCALE, size.1 / SCALE), 250);
    let counts = decoder.counts.clone();
    let mut reader = reader_of(decoder, reads);
    reader.window_budget = REVERSE_WINDOW_BYTES / u64::from(SCALE * SCALE);
    (reader, counts)
}

#[test]
fn a_backward_pass_decodes_each_stretch_about_once() {
    for size in [(1920, 1088), (3840, 2176)] {
        let decoded = |direction| {
            let (mut reader, counts) = scaled_down(size, whole(None));
            let start = match direction {
                Direction::Forward => 0,
                Direction::Backward => 249 * FRAME,
            };
            let seen = pictures_of_a_pass(&mut reader, start, direction, 640 / SCALE);
            assert_eq!(seen.len(), 250);
            assert!(reader.window.bytes() <= reader.window_budget);
            counts.decoded.get()
        };
        let forward = decoded(Direction::Forward);
        assert_eq!(forward, 250);
        let backward = decoded(Direction::Backward);
        assert!(backward <= 2 * forward, "{size:?}: {backward} decoded");
    }
}

#[test]
fn a_backward_pass_gives_the_forward_pictures() {
    for size in [640 / SCALE, 1920 / SCALE] {
        let (mut forward, _) = scaled_down((1920, 1088), whole(None));
        let mut expected = pictures_of_a_pass(&mut forward, 0, Direction::Forward, size);
        expected.reverse();
        let (mut backward, _) = scaled_down((1920, 1088), whole(None));
        let seen = pictures_of_a_pass(&mut backward, 249 * FRAME, Direction::Backward, size);
        assert!(seen == expected, "size {size}");
    }
}

#[test]
fn a_gridded_backward_pass_gives_the_forward_pictures_and_keeps_no_others() {
    let uneven: Vec<i64> = (0..250)
        .map(|frame| frame * FRAME + (frame % 3) * 700)
        .collect();
    let rate = FrameRate::new(24_000, 1_001).unwrap();
    let times = || (0..190).map(|frame| rate.frame_start(frame).unwrap().ticks());
    for slack in [0, 61] {
        let gridded = || {
            let mut decoder = Pictures::declared(&uneven, (60, 34), 250);
            decoder.slack = slack;
            let mut reader = reader_of(decoder, whole(Some(rate)));
            reader.window_budget = REVERSE_WINDOW_BYTES / u64::from(SCALE * SCALE);
            reader
        };
        let mut expected = grid_at(&mut gridded(), times(), Direction::Forward, 20);
        expected.reverse();
        let mut backward = gridded();
        let seen = grid_at(&mut backward, times().rev(), Direction::Backward, 20);
        assert!(seen == expected, "slack {slack}");
    }

    let every_second = FrameRate::new(1, 1).unwrap();
    let (mut reader, _) = scaled_down((1920, 1088), whole(Some(every_second)));
    grid_at(&mut reader, [8 * SECOND], Direction::Backward, 20);
    assert_eq!(reader.window.distinct(), 9);
}

#[test]
fn a_window_does_not_reach_before_the_range() {
    let reads = SourceReads {
        range: TimeRange::new(MediaTime(7 * SECOND), MediaTime(8 * SECOND)).unwrap(),
        grid: None,
    };
    let (mut reader, _) = scaled_down((1920, 1088), reads);
    let from = FrameFrom::Start(MediaTime(8 * SECOND - 1));
    picture(&mut reader, from, Direction::Backward, 20).unwrap();
    assert_eq!(reader.window.distinct(), 30);
}

struct StereoDecoder {
    sound: Range<i64>,
    next: i64,
    seeks: Rc<Cell<u32>>,
    cut: bool,
    refused: bool,
}

impl StereoDecoder {
    fn refusal(&mut self) -> Option<DecodeError> {
        self.refused = self.cut;
        self.cut
            .then(|| DecodeError::Damaged("the file ends here".into()))
    }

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
            return Err(self.refusal().unwrap_or(DecodeError::OutOfRange));
        }
        self.next = sample.max(self.sound.start);
        let event = self.block();
        Ok(DecodeResult { request, event })
    }

    fn decode_next(&mut self, _cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        if self.next >= self.sound.end {
            return self.refusal().map_or(Ok(DecodeEvent::EndOfStream), Err);
        }
        Ok(self.block())
    }

    fn cut_end(&self) -> Option<MediaTime> {
        let end = MediaTime::from_ticks(self.sound.end * SECOND / i64::from(RATE));
        self.refused.then_some(end)
    }
}

fn seeks_of_checked_reads(sound: Range<i64>, blocks: Range<i64>) -> u32 {
    let seeks = Rc::new(Cell::new(0));
    let decoder = StereoDecoder {
        sound: sound.clone(),
        next: 0,
        seeks: Rc::clone(&seeks),
        cut: false,
        refused: false,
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

#[test]
fn sound_of_a_cut_file_is_read_to_where_it_ends_and_refused_from_there() {
    let decoder = StereoDecoder {
        sound: 0..24_100,
        next: 0,
        seeks: Rc::default(),
        cut: true,
        refused: false,
    };
    let source = SourceId::new("s").unwrap();
    let mut reader = AudioReader::new(decoder, source, RATE, CancelToken::default());
    for block in 0..=50 {
        let given = reader
            .block(block * 480, 480, AudioChannels::Source)
            .unwrap_or_else(|error| panic!("block {block}: {error}"));
        let heard = usize::try_from((24_100 - block * 480).clamp(0, 480)).unwrap();
        assert_eq!(given.samples[..heard], vec![0.5; heard], "block {block}");
    }
    for block in [51, 52, 90] {
        assert!(
            matches!(
                reader.block(block * 480, 480, AudioChannels::Source),
                Err(DecodeError::Damaged(_))
            ),
            "block {block}"
        );
    }
}
