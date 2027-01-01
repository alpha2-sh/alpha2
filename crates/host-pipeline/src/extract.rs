//! Supplies an extraction session from decoders. A source reader works over any
//! [`alpha2_media::Decoder`] and presents its frames on the CPU; [`run`] drives an extractor and
//! records where its data came from.

use std::ops::Range;
use std::sync::Arc;

use alpha2_engine::extract::{
    AudioChannels, Direction, DriveError, ExtractRequest, ExtractSession, Extractor, FrameFrom,
    FramePlace, Need, RequestError, RequestInput, SuppliedAudio, SuppliedFrame, Supplier,
    delivered_size, mono_downmix,
};
pub use alpha2_engine::extract::{
    displayed_size, present_for_extraction, present_for_extraction_into,
};
use alpha2_media::{
    AudioBlock, CancelToken, DecodeError, DecodeEvent, DecodeRequest, DecodeRequestKind,
    DecodeResult, DecodedVideoFrame, Decoder, SourceId, SpeakerLayout,
};
use alpha2_model::{DataSet, MediaFingerprint, Project};
use alpha2_render::CpuRenderer;
use alpha2_time::{FrameRate, MediaTime, TimeRange};

use alpha2_host_media::reverse_window::ReverseWindow;

/// Pictures kept for backward reads, at most.
pub const REVERSE_WINDOW_BYTES: u64 = 128 * 1024 * 1024;

const UNKNOWN_LOOK_BACK_TICKS: i64 = 120_000;

const LONGEST_LOOK_BACK_TICKS: i64 = 1_200_000;

const DECODE_ON_TICKS: i64 = 240_000;

fn decoded_bytes(frame: &DecodedVideoFrame) -> u64 {
    frame
        .planes
        .iter()
        .map(|plane| plane.bytes.len() as u64)
        .sum()
}

fn drawn_bytes(displayed: (u32, u32), size: u32) -> u64 {
    let (width, height) = delivered_size(displayed, size);
    u64::from(width) * u64::from(height) * 4
}

#[derive(Clone)]
enum Held {
    Decoded(Arc<DecodedVideoFrame>),
    Drawn(Arc<SuppliedFrame>),
}

impl Held {
    fn bytes(&self) -> u64 {
        match self {
            Self::Decoded(frame) => decoded_bytes(frame),
            Self::Drawn(frame) => frame.rgba.len() as u64,
        }
    }
}

/// Why a [`VideoReader`] gave no picture.
#[derive(Debug)]
pub enum VideoReadError {
    /// The decoder failed or was cancelled.
    Decode(DecodeError),
    /// The picture could not be drawn.
    Draw(String),
}

impl From<DecodeError> for VideoReadError {
    fn from(error: DecodeError) -> Self {
        Self::Decode(error)
    }
}

/// What a session asks a [`VideoReader`] for: pictures of `range`, and with a `grid` only those
/// shown at its times.
#[derive(Clone, Copy, Debug)]
pub struct SourceReads {
    /// The interval read.
    pub range: TimeRange,
    /// The rate of the grid, or `None` for every picture.
    pub grid: Option<FrameRate>,
}

impl From<&RequestInput> for SourceReads {
    fn from(input: &RequestInput) -> Self {
        Self {
            range: input.range,
            grid: input.frame_rate,
        }
    }
}

enum Ahead {
    Unread,
    Frame(DecodedVideoFrame),
    End,
}

/// Frames of one source in either direction, over a [`Decoder`].
///
/// Forward reads continue the decoder after its last frame. Backward reads decode a window of
/// earlier frames forward once from the keyframe before it, keep them as decoded or as drawn at
/// the size asked for, whichever is smaller, and hand them out in reverse. A long run decodes
/// each stretch about once in either direction, whatever times it asks for.
pub struct VideoReader<D> {
    decoder: D,
    source: SourceId,
    slack: MediaTime,
    reads: SourceReads,
    cancel: CancelToken,
    generation: u64,
    shown: Option<Arc<DecodedVideoFrame>>,
    ahead: Ahead,
    first_of_stream: Option<Arc<DecodedVideoFrame>>,
    window: ReverseWindow<Held>,
    window_budget: u64,
    window_size: u32,
    window_complete_below: MediaTime,
}

impl<D: Decoder> VideoReader<D> {
    /// A reader of `source` from `decoder`, whose stream has the presentation slack `slack`,
    /// stopping at `cancel`.
    pub const fn new(
        decoder: D,
        source: SourceId,
        slack: MediaTime,
        reads: SourceReads,
        cancel: CancelToken,
    ) -> Self {
        Self {
            decoder,
            source,
            slack,
            reads,
            cancel,
            generation: 0,
            shown: None,
            ahead: Ahead::Unread,
            first_of_stream: None,
            window: ReverseWindow::new(REVERSE_WINDOW_BYTES),
            window_budget: REVERSE_WINDOW_BYTES,
            window_size: 0,
            window_complete_below: MediaTime(0),
        }
    }

    fn seek(&mut self, time: MediaTime) -> Result<Option<DecodedVideoFrame>, DecodeError> {
        self.ahead = Ahead::Unread;
        self.generation += 1;
        let request = DecodeRequest {
            source: self.source.clone(),
            time,
            kind: DecodeRequestKind::Seek,
            generation: self.generation,
        };
        match self.decoder.seek(request, &self.cancel) {
            Ok(result) => match result.event {
                DecodeEvent::Video(frame) => Ok(Some(frame)),
                DecodeEvent::EndOfStream | DecodeEvent::Retry => Ok(None),
                DecodeEvent::Audio(_) => Err(DecodeError::Unsupported(
                    "an audio stream where video was asked".to_owned(),
                )),
            },
            Err(DecodeError::OutOfRange) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn reads_nothing_past_the_cut(&self) -> bool {
        let end = self.reads.range.end();
        self.decoder.cut_end().is_some_and(|cut| end <= cut)
    }

    fn next_decoded(&mut self) -> Result<Option<DecodedVideoFrame>, DecodeError> {
        loop {
            let event = match self.decoder.decode_next(&self.cancel) {
                Err(_) if self.reads_nothing_past_the_cut() => DecodeEvent::EndOfStream,
                event => event?,
            };
            match event {
                DecodeEvent::Video(frame) => return Ok(Some(frame)),
                DecodeEvent::Retry => {}
                DecodeEvent::EndOfStream => return Ok(None),
                DecodeEvent::Audio(_) => {
                    return Err(DecodeError::Unsupported(
                        "an audio stream where video was asked".to_owned(),
                    ));
                }
            }
        }
    }

    /// The frame a session's [`Need::SourceFrame`] asks for, drawn on `renderer` for `size` and
    /// into `place` as [`present_for_extraction_into`] does, or `None` when there is none.
    ///
    /// # Errors
    /// The decoder's failure or cancellation, or a picture that cannot be drawn.
    pub fn frame(
        &mut self,
        from: FrameFrom,
        direction: Direction,
        size: u32,
        renderer: &CpuRenderer,
        place: Option<&mut FramePlace<'_>>,
    ) -> Result<Option<SuppliedFrame>, VideoReadError> {
        let slack = self.slack;
        Ok(match self.held(from, direction, size, renderer)? {
            Some(Held::Decoded(frame)) => Some(
                match place {
                    Some(place) => present_for_extraction_into(renderer, frame, slack, size, place),
                    None => present_for_extraction(renderer, frame, slack, size),
                }
                .map_err(VideoReadError::Draw)?,
            ),
            Some(Held::Drawn(frame)) => Some(
                match place.and_then(|place| place.buffer(frame.rgba.len())) {
                    Some(buffer) => {
                        buffer.copy_from_slice(&frame.rgba);
                        SuppliedFrame {
                            rgba: Vec::new(),
                            ..*frame
                        }
                    }
                    None => (*frame).clone(),
                },
            ),
            None => None,
        })
    }

    fn held(
        &mut self,
        from: FrameFrom,
        direction: Direction,
        size: u32,
        renderer: &CpuRenderer,
    ) -> Result<Option<Held>, VideoReadError> {
        let decoded = match (from, direction) {
            (FrameFrom::Start(time), _) => {
                let deadline = time.presentation_deadline(self.slack);
                if let Some(first) = self
                    .first_of_stream
                    .as_ref()
                    .filter(|first| deadline < first.pts)
                {
                    return Ok(Some(Held::Decoded(Arc::clone(first))));
                }
                if direction == Direction::Forward {
                    self.window = ReverseWindow::new(self.window_budget);
                } else if let Some(held) = self.last_before(
                    MediaTime(deadline.ticks().saturating_add(1)),
                    size,
                    renderer,
                )? {
                    return Ok(Some(held));
                }
                self.shown_at(time)
            }
            (FrameFrom::After(pts), Direction::Forward) => self.next_after(pts),
            (FrameFrom::After(pts), Direction::Backward) => {
                return self.last_before(pts, size, renderer);
            }
        }?;
        Ok(decoded.map(Held::Decoded))
    }

    fn shown_at(&mut self, time: MediaTime) -> Result<Option<Arc<DecodedVideoFrame>>, DecodeError> {
        let deadline = time.presentation_deadline(self.slack);
        if let Some(shown) = self.shown.clone().filter(|shown| shown.pts <= deadline) {
            self.read_ahead()?;
            match &self.ahead {
                Ahead::Frame(ahead) if ahead.pts <= deadline => {
                    if deadline.ticks() - ahead.pts.ticks() <= DECODE_ON_TICKS {
                        return self.read_on(deadline);
                    }
                }
                _ => return Ok(Some(shown)),
            }
        }
        self.shown = self.seek(time)?.map(Arc::new);
        if self
            .shown
            .as_ref()
            .is_some_and(|shown| shown.pts > deadline)
        {
            self.first_of_stream.clone_from(&self.shown);
        }
        Ok(self.shown.clone())
    }

    fn next_after(
        &mut self,
        pts: MediaTime,
    ) -> Result<Option<Arc<DecodedVideoFrame>>, DecodeError> {
        if self.shown.as_ref().is_none_or(|shown| shown.pts != pts) {
            self.shown = self.seek(pts)?.map(Arc::new);
            if self.shown.is_none() {
                return Ok(None);
            }
        }
        while let Some(frame) = self.take_ahead()? {
            if frame.pts > pts {
                self.shown = Some(Arc::new(frame));
                return Ok(self.shown.clone());
            }
        }
        Ok(None)
    }

    fn read_ahead(&mut self) -> Result<(), DecodeError> {
        if matches!(self.ahead, Ahead::Unread) {
            self.ahead = self.next_decoded()?.map_or(Ahead::End, Ahead::Frame);
        }
        Ok(())
    }

    fn take_ahead(&mut self) -> Result<Option<DecodedVideoFrame>, DecodeError> {
        self.read_ahead()?;
        Ok(match std::mem::replace(&mut self.ahead, Ahead::Unread) {
            Ahead::Frame(frame) => Some(frame),
            Ahead::Unread | Ahead::End => {
                self.ahead = Ahead::End;
                None
            }
        })
    }

    fn read_on(
        &mut self,
        deadline: MediaTime,
    ) -> Result<Option<Arc<DecodedVideoFrame>>, DecodeError> {
        while let Some(frame) = self.take_ahead()? {
            if frame.pts > deadline {
                self.ahead = Ahead::Frame(frame);
                break;
            }
            self.shown = Some(Arc::new(frame));
        }
        Ok(self.shown.clone())
    }

    fn last_before(
        &mut self,
        bound: MediaTime,
        size: u32,
        renderer: &CpuRenderer,
    ) -> Result<Option<Held>, VideoReadError> {
        if self
            .first_of_stream
            .as_ref()
            .is_some_and(|first| bound <= first.pts)
        {
            return Ok(None);
        }
        if size != self.window_size
            || bound > self.window_complete_below
            || self.window.last_before(bound, Held::bytes).is_none()
        {
            self.shown = None;
            self.fill_window(bound, size, renderer)?;
            self.window_size = size;
        }
        self.window_complete_below = bound;
        Ok(self
            .window
            .last_before(bound, Held::bytes)
            .map(|held| (**held).clone()))
    }

    fn look_back(&self, size: u32) -> i64 {
        let known = self.decoder.streams().iter().find_map(|stream| {
            let (width, height) = stream.dimensions?;
            let frame_ticks = stream.frame_rate?.frame_start(1)?.ticks();
            let grid_ticks = match self.reads.grid {
                Some(grid) => grid.frame_start(1)?.ticks(),
                None => 0,
            };
            let decoded = stream
                .frame_bytes
                .unwrap_or_else(|| u64::from(width) * u64::from(height) * 3 / 2);
            let bytes = drawn_bytes((width, height), size).min(decoded).max(1);
            let pictures = i64::try_from(self.window_budget / bytes).ok()?.max(1);
            Some(pictures.saturating_mul(frame_ticks.max(grid_ticks)))
        });
        known
            .unwrap_or(UNKNOWN_LOOK_BACK_TICKS)
            .clamp(1, LONGEST_LOOK_BACK_TICKS)
    }

    fn asked_for(&self, frame: MediaTime, next: MediaTime) -> bool {
        let Some(grid) = self.reads.grid else {
            return true;
        };
        let latest = MediaTime(next.ticks() - 1 - self.slack.ticks());
        grid.frame_at_or_before(latest)
            .and_then(|index| grid.frame_start(index))
            .is_none_or(|time| time.presentation_deadline(self.slack) >= frame)
    }

    fn hold(
        &self,
        frame: Arc<DecodedVideoFrame>,
        size: u32,
        renderer: &CpuRenderer,
    ) -> Result<Held, VideoReadError> {
        if drawn_bytes(displayed_size(&frame), size) >= decoded_bytes(&frame) {
            return Ok(Held::Decoded(frame));
        }
        present_for_extraction(renderer, frame, self.slack, size)
            .map(|drawn| Held::Drawn(Arc::new(drawn)))
            .map_err(VideoReadError::Draw)
    }

    fn fill_window(
        &mut self,
        pts: MediaTime,
        size: u32,
        renderer: &CpuRenderer,
    ) -> Result<(), VideoReadError> {
        let into_range = pts.ticks() - self.reads.range.start().ticks();
        let mut back = self.look_back(size);
        if into_range > 0 {
            back = back.min(into_range);
        }
        loop {
            let start = MediaTime(pts.ticks().saturating_sub(back));
            let mut frames = ReverseWindow::new(self.window_budget);
            let mut current = self.seek(start)?.map(Arc::new);
            if let Some(first) = current.as_ref().filter(|first| {
                first.pts < pts && first.pts > start.presentation_deadline(self.slack)
            }) {
                self.first_of_stream = Some(Arc::clone(first));
            }
            while let Some(frame) = current.filter(|frame| frame.pts < pts) {
                let next = self.next_decoded()?.map(Arc::new);
                let until = next.as_ref().map_or(pts, |next| next.pts.min(pts));
                if until == pts || self.asked_for(frame.pts, until) {
                    let held = self.hold(Arc::clone(&frame), size, renderer)?;
                    frames.push(frame.pts, Arc::new(held), Held::bytes);
                }
                current = next;
            }
            if !frames.is_empty() || start.ticks() <= 0 {
                self.window = frames;
                return Ok(());
            }
            back = back.saturating_mul(2);
        }
    }
}

/// Audio of one source at one rate, over a [`Decoder`] delivering that rate.
pub struct AudioReader<D> {
    decoder: D,
    source: SourceId,
    cancel: CancelToken,
    generation: u64,
    rate: u32,
    /// Decoded samples from `buffer_start`, one vector a channel, with their speakers.
    buffer: Option<AudioBlock>,
    ended: bool,
    speakers: Option<SpeakerLayout>,
    past_end: Option<i64>,
    before_sound: Option<Range<i64>>,
    cut: Option<(i64, DecodeError)>,
}

impl<D: Decoder> AudioReader<D> {
    /// A reader of `source` from `decoder`, which delivers `rate` samples a second.
    pub const fn new(decoder: D, source: SourceId, rate: u32, cancel: CancelToken) -> Self {
        Self {
            decoder,
            source,
            cancel,
            generation: 0,
            rate,
            buffer: None,
            ended: false,
            speakers: None,
            past_end: None,
            before_sound: None,
            cut: None,
        }
    }

    fn reset_at(&mut self, sample: i64) -> Result<(), DecodeError> {
        self.generation += 1;
        let time = MediaTime(alpha2_media::sample_ticks_floor(sample, self.rate));
        let request = DecodeRequest {
            source: self.source.clone(),
            time,
            kind: DecodeRequestKind::Seek,
            generation: self.generation,
        };
        self.ended = false;
        self.before_sound = None;
        self.buffer = match self.decoder.seek(request, &self.cancel) {
            Ok(DecodeResult {
                event: DecodeEvent::Audio(block),
                ..
            }) => {
                self.speakers = Some(block.speakers);
                self.before_sound =
                    (sample < block.start_sample).then_some(sample..block.start_sample);
                Some(block)
            }
            Ok(DecodeResult {
                event: DecodeEvent::EndOfStream,
                ..
            })
            | Err(DecodeError::OutOfRange) => {
                self.ended = true;
                self.past_end = Some(sample);
                None
            }
            Ok(_) => {
                self.ended = true;
                None
            }
            Err(error) => {
                self.end_at_the_cut(sample, error)?;
                self.past_end = Some(sample);
                None
            }
        };
        Ok(())
    }

    fn end_at_the_cut(&mut self, sample: i64, error: DecodeError) -> Result<(), DecodeError> {
        let Some(cut) = self.decoder.cut_end() else {
            return Err(error);
        };
        let cut = crate::audio_windows::ticks_to_samples_ceil(cut.ticks(), self.rate);
        if sample >= cut {
            return Err(error);
        }
        self.cut = Some((cut, error));
        self.ended = true;
        Ok(())
    }

    fn source_speakers(&mut self) -> Result<SpeakerLayout, DecodeError> {
        if self.speakers.is_none() {
            let past_end = self.past_end;
            self.reset_at(0)?;
            self.buffer = None;
            self.past_end = past_end;
        }
        Ok(*self.speakers.get_or_insert(SpeakerLayout::MONO))
    }

    fn in_silence_before_buffer(&self, sample: i64) -> bool {
        self.before_sound.as_ref().is_some_and(|silent| {
            silent.contains(&sample)
                && self
                    .buffer
                    .as_ref()
                    .is_some_and(|buffer| buffer.start_sample == silent.end)
        })
    }

    fn extend(&mut self, start_sample: i64) -> Result<bool, DecodeError> {
        if self.ended {
            return Ok(false);
        }
        loop {
            let event = match self.decoder.decode_next(&self.cancel) {
                Ok(event) => event,
                Err(error) => {
                    self.end_at_the_cut(start_sample, error)?;
                    DecodeEvent::EndOfStream
                }
            };
            match event {
                DecodeEvent::Audio(block) => {
                    self.speakers = Some(block.speakers);
                    match &mut self.buffer {
                        Some(buffer)
                            if buffer.end_sample() == block.start_sample
                                && buffer.channels.len() == block.channels.len() =>
                        {
                            for (held, more) in buffer.channels.iter_mut().zip(block.channels) {
                                held.extend(more);
                            }
                        }
                        _ => self.buffer = Some(block),
                    }
                    return Ok(true);
                }
                DecodeEvent::Retry => {}
                DecodeEvent::EndOfStream => {
                    self.ended = true;
                    self.past_end = self.buffer.as_ref().map(AudioBlock::end_sample);
                    return Ok(false);
                }
                DecodeEvent::Video(_) => {
                    return Err(DecodeError::Unsupported(
                        "a video stream where audio was asked".to_owned(),
                    ));
                }
            }
        }
    }

    /// Exactly `frames` frames from `start_sample`, in `channels`, silence outside the stream.
    ///
    /// # Errors
    /// The decoder's failure or cancellation.
    pub fn block(
        &mut self,
        start_sample: i64,
        frames: u32,
        channels: AudioChannels,
    ) -> Result<SuppliedAudio, DecodeError> {
        let end = start_sample + i64::from(frames);
        if let Some((_, error)) = self.cut.as_ref().filter(|(cut, _)| start_sample >= *cut) {
            return Err(error.clone());
        }
        let covers_start = self.buffer.as_ref().is_some_and(|buffer| {
            buffer.start_sample <= start_sample && start_sample <= buffer.end_sample()
        }) || self.in_silence_before_buffer(start_sample);
        if self.past_end.is_some_and(|end| start_sample >= end) {
            self.buffer = None;
        } else if !covers_start {
            self.reset_at(start_sample)?;
        }
        while self
            .buffer
            .as_ref()
            .is_some_and(|buffer| buffer.end_sample() < end)
        {
            if !self.extend(start_sample)? {
                break;
            }
        }
        let length = usize::try_from(frames).unwrap_or(0);
        let Some(buffer) = &self.buffer else {
            let speakers = match channels {
                AudioChannels::Mono => SpeakerLayout::MONO,
                AudioChannels::Source => self.source_speakers()?,
            };
            return Ok(SuppliedAudio {
                speakers,
                samples: vec![0.0; length * speakers.channels()],
            });
        };
        let speakers = buffer.speakers;
        let planes = buffer
            .channels
            .iter()
            .map(|plane| {
                (0..length)
                    .map(|offset| {
                        let index =
                            start_sample + i64::try_from(offset).unwrap_or(0) - buffer.start_sample;
                        usize::try_from(index)
                            .ok()
                            .and_then(|index| plane.get(index))
                            .copied()
                            .unwrap_or(0.0)
                    })
                    .collect::<Vec<f32>>()
            })
            .collect::<Vec<_>>();
        // Drop what no later forward block can need, keeping memory bounded.
        if let Some(buffer) = &mut self.buffer {
            let keep_from = usize::try_from(start_sample - buffer.start_sample)
                .unwrap_or(0)
                .min(buffer.frames());
            if keep_from > 0 {
                for plane in &mut buffer.channels {
                    plane.drain(..keep_from);
                }
                buffer.start_sample += i64::try_from(keep_from).unwrap_or(0);
            }
        }
        Ok(match channels {
            AudioChannels::Mono => {
                let mono =
                    mono_downmix(speakers.speakers(), &planes).unwrap_or_else(|| vec![0.0; length]);
                SuppliedAudio {
                    speakers: SpeakerLayout::MONO,
                    samples: mono,
                }
            }
            AudioChannels::Source => SuppliedAudio {
                speakers,
                samples: planes.concat(),
            },
        })
    }
}

/// Supplies a session's source needs from a video and an audio reader; timeline needs come from
/// the host's own renderer and are refused here.
pub struct ReaderSupplier<'a, V, A> {
    renderer: &'a CpuRenderer,
    video: Option<VideoReader<V>>,
    audio: Option<AudioReader<A>>,
    failure: Option<DecodeError>,
}

impl<'a, V: Decoder, A: Decoder> ReaderSupplier<'a, V, A> {
    /// A supplier presenting frames on `renderer`.
    pub const fn new(
        renderer: &'a CpuRenderer,
        video: Option<VideoReader<V>>,
        audio: Option<AudioReader<A>>,
    ) -> Self {
        Self {
            renderer,
            video,
            audio,
            failure: None,
        }
    }

    /// The decode error behind the last text a need was answered with, taken once.
    pub const fn take_failure(&mut self) -> Option<DecodeError> {
        self.failure.take()
    }
}

impl<V: Decoder, A: Decoder> Supplier for ReaderSupplier<'_, V, A> {
    fn frame(&mut self, need: &Need) -> Result<Option<SuppliedFrame>, String> {
        self.source_frame(need, None)
    }

    fn frame_into(
        &mut self,
        need: &Need,
        place: &mut FramePlace<'_>,
    ) -> Result<Option<SuppliedFrame>, String> {
        self.source_frame(need, Some(place))
    }

    fn audio(&mut self, need: &Need) -> Result<SuppliedAudio, String> {
        let Need::SourceAudio {
            start_sample,
            frames,
            channels,
            ..
        } = need
        else {
            return Err("timeline audio comes from the host's mixer".to_owned());
        };
        let reader = self
            .audio
            .as_mut()
            .ok_or_else(|| "no audio reader".to_owned())?;
        reader
            .block(*start_sample, *frames, *channels)
            .map_err(|error| self.failure.insert(error).to_string())
    }
}

impl<V: Decoder, A: Decoder> ReaderSupplier<'_, V, A> {
    fn source_frame(
        &mut self,
        need: &Need,
        place: Option<&mut FramePlace<'_>>,
    ) -> Result<Option<SuppliedFrame>, String> {
        let Need::SourceFrame {
            from,
            direction,
            size,
            ..
        } = need
        else {
            return Err("timeline frames come from the host's renderer".to_owned());
        };
        let reader = self
            .video
            .as_mut()
            .ok_or_else(|| "no video reader".to_owned())?;
        reader
            .frame(*from, *direction, *size, self.renderer, place)
            .map_err(|error| match error {
                VideoReadError::Decode(error) => self.failure.insert(error).to_string(),
                VideoReadError::Draw(why) => why,
            })
    }
}

/// Why [`run`] failed.
#[derive(Debug)]
pub enum RunError {
    /// The request did not fit the descriptor or project.
    Request(RequestError),
    /// The run failed.
    Drive(DriveError),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request(error) => error.fmt(formatter),
            Self::Drive(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for RunError {}

/// Runs `extractor` over `request` with inputs from `supplier`, and sets each source-anchored
/// result's `made_from` to `original`, the fingerprint of the original source (also when the
/// frames came from a proxy). `on_progress` is told of the run as
/// [`alpha2_engine::extract::drive_with_progress`] says.
///
/// # Errors
/// [`RunError`] for a refused request, a failed run, or one `on_progress` stopped.
pub fn run(
    project: &Project,
    request: ExtractRequest,
    extractor: &mut dyn Extractor,
    supplier: &mut dyn Supplier,
    original: Option<&MediaFingerprint>,
    on_progress: &mut dyn FnMut(&ExtractSession) -> Result<(), DriveError>,
) -> Result<Vec<DataSet>, RunError> {
    let descriptor = extractor.describe().clone();
    let session = ExtractSession::new(project, &descriptor, request).map_err(RunError::Request)?;
    let mut sets =
        alpha2_engine::extract::drive_with_progress(session, extractor, supplier, on_progress)
            .map_err(RunError::Drive)?;
    for set in &mut sets {
        if set.anchor.source().is_some() {
            set.made_from = original.cloned();
        }
    }
    Ok(sets)
}

#[cfg(test)]
#[path = "extract_tests.rs"]
mod tests;
