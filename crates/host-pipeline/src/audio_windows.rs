//! Decoded audio held in windows around what a mix reads, within a byte budget. The decoders
//! belong to the source streams and outlive the windows they fill.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::Builder;
use std::time::Duration;

use alpha2_host_media::request_watch::{beat_request, watch_request};
use alpha2_media::{
    AudioBlock, AudioBlockProvider, AudioSpan, CancelToken, DecodeError, DecodeEvent,
    DecodeRequest, DecodeRequestKind, Decoder, MAX_AUDIO_CHANNELS, SourceId, SpeakerLayout,
};
use alpha2_time::{MediaTime, TICKS_PER_SECOND};

/// Samples each side of a read the mix's interpolation reaches.
pub const AUDIO_INTERPOLATION_MARGIN: i64 = 2;

/// A source's audio decoder as the windows drive it, from one thread at a time.
pub trait WindowedAudioDecoder: Decoder + Send {
    /// Channels of every block it returns.
    fn channels(&self) -> usize;
    /// The speaker each channel feeds.
    fn speakers(&self) -> SpeakerLayout;
}

/// Why the windows could not hold what a mix reads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AudioWindowError {
    /// A source the mix reads has no file.
    MissingInput(String),
    /// The windows cannot fit the byte budget.
    ResourceLimit(String),
    /// A decoder failed.
    Decode(DecodeError),
    /// A decoder broke its contract.
    Broken(String),
}

impl std::fmt::Display for AudioWindowError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingInput(message) | Self::ResourceLimit(message) | Self::Broken(message) => {
                formatter.write_str(message)
            }
            Self::Decode(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for AudioWindowError {}

/// A byte budget a scale may shrink, which still holds what one read needs up to the unscaled
/// budget: only a budget too small before any scale refuses.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ByteBudget {
    /// The budget after the scale.
    pub bytes: u64,
    /// The unscaled budget.
    pub ceiling: u64,
}

impl ByteBudget {
    /// A budget no scale shrank.
    #[must_use]
    pub const fn exact(bytes: u64) -> Self {
        Self {
            bytes,
            ceiling: bytes,
        }
    }

    /// The budget, or `least` up to the unscaled budget where the scale shrank it below that.
    #[must_use]
    pub fn holding(self, least: u64) -> u64 {
        self.bytes.max(least.min(self.ceiling))
    }
}

impl From<u64> for ByteBudget {
    fn from(bytes: u64) -> Self {
        Self::exact(bytes)
    }
}

/// Opens a source's audio stream (`None` is its default one) for the windows, on any thread and for
/// several streams at once.
pub type OpenAudio<D> =
    Arc<dyn Fn(&SourceId, Option<u32>) -> Result<D, AudioWindowError> + Send + Sync>;

/// Seeking this far before a backward read lets the following, slightly earlier reads continue the
/// window.
const BACKWARD_READAHEAD_SECONDS: i64 = 1;

/// A window filled to a sample ends at most one block past it.
const AUDIO_DECODE_BLOCK_FRAMES: usize = 4_096;

const JUMPING_DECODERS_PER_STREAM: usize = 4;

const IDLE_DECODERS_OF_ALL_STREAMS: usize = 8;

const MOST_STREAMS_DECODING_AT_ONCE: usize = 8;

const FILTER_READAHEAD_SAMPLES: i64 = 4_096;

const LOOK_FOR_PROGRESS: Duration = Duration::from_millis(100);

struct SourceCut {
    sample: i64,
    error: DecodeError,
}

impl SourceCut {
    fn met_by<D: WindowedAudioDecoder>(
        read: &WindowRead<'_, D>,
        decoder: &D,
        span: (i64, i64),
        error: DecodeError,
    ) -> Result<Self, AudioWindowError> {
        let Some(end) = decoder.cut_end() else {
            return Err(AudioWindowError::Decode(error));
        };
        let sample = ticks_to_samples_ceil(end.ticks(), read.sample_rate);
        let cut = Self { sample, error };
        cut.check(span)?;
        Ok(cut)
    }

    fn check(&self, (start, end): (i64, i64)) -> Result<(), AudioWindowError> {
        if start >= self.sample || end > self.sample.saturating_add(FILTER_READAHEAD_SAMPLES) {
            return Err(AudioWindowError::Decode(self.error.clone()));
        }
        Ok(())
    }
}

struct SourceWindow {
    id: u64,
    samples: AudioBlock,
    /// The request can start before the stream's first sample; that prefix is known silence and
    /// is not allocated.
    covered_start: i64,
    /// Past the window the source is silent.
    ended: bool,
    cut: Option<SourceCut>,
    /// A read before this moves backward, as a reversed clip reads.
    last_start: i64,
}

impl SourceWindow {
    fn end(&self) -> i64 {
        self.samples
            .start_sample
            .saturating_add(audio_block_frames(&self.samples))
    }

    fn continues_at(&self, start: i64) -> bool {
        start >= self.covered_start && (start <= self.end() || self.ended)
    }

    fn holds(&self, end: i64) -> bool {
        self.ended || self.end() >= end
    }

    /// Reserves every channel up to `end` plus the decoder block that may run past it, so the
    /// window's growth never doubles past what was checked.
    fn reserve_to(
        &mut self,
        source: &SourceId,
        end: i64,
        limit: u64,
    ) -> Result<(), AudioWindowError> {
        let frames = usize::try_from(end.saturating_sub(self.samples.start_sample))
            .unwrap_or(usize::MAX)
            .saturating_add(AUDIO_DECODE_BLOCK_FRAMES);
        let channels = self.samples.channels.len();
        let bytes = u64::try_from(frames)
            .unwrap_or(u64::MAX)
            .saturating_mul(u64::try_from(channels).unwrap_or(u64::MAX))
            .saturating_mul(4);
        if bytes > limit {
            return Err(AudioWindowError::ResourceLimit(format!(
                "the audio mix reads {frames} samples of {channels} channels of source {} at once, \
                 {bytes} bytes, over the {limit} bytes the audio window budget has left",
                source.as_str(),
            )));
        }
        for channel in &mut self.samples.channels {
            channel.reserve_exact(frames.saturating_sub(channel.len()));
        }
        Ok(())
    }
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum Filling {
    Nothing,
    Jumped(u64),
    GrownByLaterReads(u64),
}

impl Filling {
    fn fills(self, window: u64) -> bool {
        matches!(self, Self::Jumped(id) | Self::GrownByLaterReads(id) if id == window)
    }
}

struct StreamDecoder<D> {
    decoder: D,
    filling: Filling,
    last_used: u64,
}

struct StreamAudio<D> {
    channels: usize,
    windows: Vec<SourceWindow>,
    decoders: Vec<StreamDecoder<D>>,
}

impl<D> Default for StreamAudio<D> {
    fn default() -> Self {
        Self {
            channels: 1,
            windows: Vec::new(),
            decoders: Vec::new(),
        }
    }
}

impl<D> StreamAudio<D> {
    fn has_to_seek(&self, spans: &[(i64, i64)]) -> bool {
        let is_filled = |window: &SourceWindow| {
            let mut decoders = self.decoders.iter();
            decoders.any(|decoder| decoder.filling.fills(window.id))
        };
        let reads_on = |&(start, end): &(i64, i64)| {
            self.windows.iter().any(|window| {
                window.continues_at(start) && (window.holds(end) || is_filled(window))
            })
        };
        !spans.iter().all(reads_on)
    }

    fn most_bytes_reading(&self, spans: &[(i64, i64)], sample_rate: u32) -> u64 {
        let channels = if self.decoders.is_empty() {
            MAX_AUDIO_CHANNELS
        } else {
            self.channels
        };
        let blocks_around = i64::try_from(2 * AUDIO_DECODE_BLOCK_FRAMES).unwrap_or(i64::MAX);
        let readahead = if self.windows.is_empty() {
            0
        } else {
            backward_readahead(sample_rate)
        };
        let frames = spans.iter().fold(0_i64, |frames, &(start, end)| {
            frames
                .saturating_add(end.saturating_sub(start))
                .saturating_add(blocks_around)
                .saturating_add(readahead)
        });
        sample_bytes(frames, channels).saturating_add(window_bytes(&self.windows))
    }

    fn drop_windows(&mut self) {
        self.windows.clear();
        for decoder in &mut self.decoders {
            decoder.filling = Filling::Nothing;
        }
    }

    fn release(&mut self, window: u64) {
        if let Some(decoder) = self.filler(window) {
            decoder.filling = Filling::Nothing;
        }
    }

    fn filler(&mut self, window: u64) -> Option<&mut StreamDecoder<D>> {
        self.decoders
            .iter_mut()
            .find(|decoder| decoder.filling.fills(window))
    }

    fn has_idle_decoder(&self) -> bool {
        self.decoders
            .iter()
            .any(|decoder| decoder.filling == Filling::Nothing)
    }

    fn longest_unused_movable_decoder(
        &mut self,
    ) -> Result<&mut StreamDecoder<D>, AudioWindowError> {
        self.decoders
            .iter_mut()
            .filter(|decoder| !matches!(decoder.filling, Filling::GrownByLaterReads(_)))
            .min_by_key(|decoder| (decoder.filling != Filling::Nothing, decoder.last_used))
            .ok_or_else(|| AudioWindowError::Broken("no audio decoder is open".to_owned()))
    }
}

fn backward_readahead(sample_rate: u32) -> i64 {
    BACKWARD_READAHEAD_SECONDS * i64::from(sample_rate)
}

struct WindowRead<'a, D> {
    source: &'a AudioStreamKey,
    sample_rate: u32,
    open: &'a OpenAudio<D>,
    cancel: &'a CancelToken,
    number: u64,
}

impl<D: WindowedAudioDecoder> StreamAudio<D> {
    fn open(&mut self, read: &WindowRead<'_, D>) -> Result<(), AudioWindowError> {
        let decoder = (read.open)(&read.source.0, read.source.1)?;
        self.channels = decoder.channels().max(1);
        self.decoders.push(StreamDecoder {
            decoder,
            filling: Filling::Nothing,
            last_used: 0,
        });
        Ok(())
    }

    fn jump(
        &mut self,
        read: &WindowRead<'_, D>,
        (start, end): (i64, i64),
        backward: bool,
    ) -> Result<SourceWindow, AudioWindowError> {
        let jumping = self
            .decoders
            .iter()
            .filter(|decoder| matches!(decoder.filling, Filling::Jumped(_)))
            .count();
        if !self.has_idle_decoder() && jumping < JUMPING_DECODERS_PER_STREAM {
            self.open(read)?;
        }
        let decoder = self.longest_unused_movable_decoder()?;
        decoder.filling = Filling::Jumped(read.number);
        decoder.last_used = read.number;

        let seek_start = if backward {
            start
                .saturating_sub(backward_readahead(read.sample_rate))
                .max(0)
        } else {
            start
        };
        let (block, cut) = seek_to(&mut decoder.decoder, read, seek_start, (start, end))?;
        let ended = block.is_none();
        let samples = block.unwrap_or_else(|| AudioBlock {
            start_sample: seek_start,
            sample_rate: read.sample_rate,
            speakers: decoder.decoder.speakers(),
            channels: vec![Vec::new(); decoder.decoder.channels()],
        });
        Ok(SourceWindow {
            id: read.number,
            samples,
            covered_start: seek_start.min(start),
            ended,
            cut,
            last_start: start,
        })
    }

    fn resume_with_another_decoder(
        &mut self,
        read: &WindowRead<'_, D>,
        window: &mut SourceWindow,
        end: i64,
    ) -> Result<(), AudioWindowError> {
        if !self.has_idle_decoder() {
            self.open(read)?;
        }
        let decoder = self.longest_unused_movable_decoder()?;
        decoder.filling = Filling::GrownByLaterReads(window.id);
        let span = (window.last_start, end);
        let (block, cut) = seek_to(&mut decoder.decoder, read, window.end(), span)?;
        match block {
            Some(block) => append_audio_block(&mut window.samples, block)?,
            None => window.ended = true,
        }
        window.cut = cut;
        Ok(())
    }

    /// The full growth is reserved and checked against `limit` before anything past the first
    /// block is decoded.
    fn fill(
        &mut self,
        read: &WindowRead<'_, D>,
        window: &mut SourceWindow,
        end: i64,
        continued: bool,
        limit: u64,
    ) -> Result<(), AudioWindowError> {
        let span = (window.last_start, end);
        if let Some(cut) = &window.cut {
            cut.check(span)?;
        }
        if !window.holds(end) {
            window.reserve_to(&read.source.0, end, limit)?;
            if self.filler(window.id).is_none() {
                self.resume_with_another_decoder(read, window, end)?;
            }
            let decoder = self
                .filler(window.id)
                .ok_or_else(|| AudioWindowError::Broken("no audio decoder is open".to_owned()))?;
            decoder.last_used = read.number;
            if continued {
                decoder.filling = Filling::GrownByLaterReads(window.id);
            }
            while !window.holds(end) {
                beat_request();
                let event = match decoder.decoder.decode_next(read.cancel) {
                    Ok(event) => event,
                    Err(error) => {
                        window.cut = Some(SourceCut::met_by(read, &decoder.decoder, span, error)?);
                        DecodeEvent::EndOfStream
                    }
                };
                match event {
                    DecodeEvent::Audio(block) => append_audio_block(&mut window.samples, block)?,
                    DecodeEvent::EndOfStream => window.ended = true,
                    DecodeEvent::Retry | DecodeEvent::Video(_) => {}
                }
            }
        }
        if window.ended {
            self.release(window.id);
        }
        Ok(())
    }

    fn ensure_windows(
        &mut self,
        read: &mut WindowRead<'_, D>,
        spans: &[(i64, i64)],
        budget: u64,
    ) -> Result<(), AudioWindowError> {
        let mut left = std::mem::take(&mut self.windows);
        let mut kept = spans
            .iter()
            .map(|&(start, _)| {
                left.iter()
                    .position(|window| window.continues_at(start))
                    .map(|index| left.swap_remove(index))
            })
            .collect::<Vec<_>>()
            .into_iter();
        for window in &left {
            self.release(window.id);
        }
        let reads_ahead = spans.len() <= JUMPING_DECODERS_PER_STREAM;
        let mut left_at = left
            .into_iter()
            .map(|window| window.last_start)
            .collect::<Vec<_>>();
        for &(start, end) in spans {
            read.number += 1;
            let grown = kept.next().flatten();
            let continues = grown.is_some();
            let (mut window, backward) = if let Some(window) = grown {
                let backward = start < window.last_start;
                (window, backward)
            } else {
                let backward = left_at.pop().is_some_and(|last| {
                    reads_ahead
                        && start < last
                        && last - start <= backward_readahead(read.sample_rate)
                });
                let window = self.jump(read, (start, end), backward)?;
                (window, backward)
            };
            window.last_start = start;
            let held = window_bytes(&self.windows)
                .saturating_add(window_bytes(kept.as_slice().iter().flatten()));
            let limit = budget.saturating_sub(held);
            self.fill(read, &mut window, end, continues, limit)?;
            let next_reads_want_what_lies_before = backward;
            if !next_reads_want_what_lies_before {
                trim_audio_window(&mut window.samples, start);
                window.covered_start = start;
            }
            self.windows.push(window);
        }
        Ok(())
    }
}

struct StreamRead<'a, D> {
    stream: &'a mut StreamAudio<D>,
    read: WindowRead<'a, D>,
    spans: Vec<(i64, i64)>,
    most_bytes: u64,
    outcome: Result<(), AudioWindowError>,
}

impl<D: WindowedAudioDecoder> StreamRead<'_, D> {
    fn run(&mut self, budget: u64) {
        let mut stream = std::mem::take(self.stream);
        self.outcome = stream.ensure_windows(&mut self.read, &self.spans, budget);
        let no_decoder_failed = matches!(
            self.outcome,
            Ok(()) | Err(AudioWindowError::ResourceLimit(_))
        );
        if self.outcome.is_err() {
            stream.drop_windows();
        }
        if no_decoder_failed {
            *self.stream = stream;
        }
    }
}

fn most_bytes<D>(reads: &[StreamRead<'_, D>]) -> u64 {
    reads
        .iter()
        .fold(0_u64, |bytes, read| bytes.saturating_add(read.most_bytes))
}

fn read_in_turn<D: WindowedAudioDecoder>(
    reads: Vec<StreamRead<'_, D>>,
    budget: u64,
) -> Result<(), AudioWindowError> {
    let mut held = reads.iter().fold(0_u64, |bytes, read| {
        bytes.saturating_add(window_bytes(&read.stream.windows))
    });
    for mut read in reads {
        let others = held.saturating_sub(window_bytes(&read.stream.windows));
        read.run(budget.saturating_sub(others));
        read.outcome?;
        held = others.saturating_add(window_bytes(&read.stream.windows));
    }
    Ok(())
}

fn read_at_once<D: WindowedAudioDecoder>(
    mut reads: Vec<StreamRead<'_, D>>,
    budget: u64,
    threads: usize,
) -> Result<(), AudioWindowError> {
    let all = most_bytes(&reads);
    let queue = Mutex::new(reads.iter_mut());
    let work = || {
        loop {
            let next = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
            let Some(read) = next else { break };
            let others = all.saturating_sub(read.most_bytes);
            read.run(budget.saturating_sub(others));
        }
    };
    let steps = Arc::new(AtomicU64::new(0));
    std::thread::scope(|scope| {
        let (running, ended) = channel::<()>();
        let helpers = (1..threads)
            .map_while(|_| {
                let (running, steps) = (running.clone(), Arc::clone(&steps));
                let work = &work;
                Builder::new()
                    .name("alpha2-audio-jump".into())
                    .spawn_scoped(scope, move || {
                        let _running = running;
                        let _watch = watch_request(move || {
                            steps.fetch_add(1, Ordering::Relaxed);
                        });
                        work();
                    })
                    .ok()
            })
            .collect::<Vec<_>>();
        drop(running);
        work();
        let mut seen = 0;
        while ended.recv_timeout(LOOK_FOR_PROGRESS) == Err(RecvTimeoutError::Timeout) {
            let reached = steps.load(Ordering::Relaxed);
            if reached != seen {
                seen = reached;
                beat_request();
            }
        }
        for helper in helpers {
            if let Err(panic) = helper.join() {
                std::panic::resume_unwind(panic);
            }
        }
    });
    reads.into_iter().try_for_each(|read| read.outcome)
}

fn seek_to<D: WindowedAudioDecoder>(
    decoder: &mut D,
    read: &WindowRead<'_, D>,
    start: i64,
    span: (i64, i64),
) -> Result<(Option<AudioBlock>, Option<SourceCut>), AudioWindowError> {
    beat_request();
    let request = DecodeRequest {
        source: read.source.0.clone(),
        time: MediaTime::from_ticks(samples_to_ticks_ceil(start, read.sample_rate)),
        kind: DecodeRequestKind::Seek,
        generation: 0,
    };
    match decoder.seek(request, read.cancel) {
        Ok(result) => match result.event {
            DecodeEvent::Audio(block) => Ok((Some(block), None)),
            _ => Err(AudioWindowError::Broken(format!(
                "audio source {} did not decode a block",
                read.source.0.as_str()
            ))),
        },
        Err(DecodeError::OutOfRange) => Ok((None, None)),
        Err(error) => SourceCut::met_by(read, decoder, span, error).map(|cut| (None, Some(cut))),
    }
}

/// A source's audio stream as the mix reads it (`AudioNeed::stream`); `None` is the default one.
pub type AudioStreamKey = (SourceId, Option<u32>);

/// Every source stream's windows, for one mix.
pub struct WindowedAudioSources<D> {
    /// The rate the mix reads at.
    pub sample_rate: u32,
    open: OpenAudio<D>,
    streams: BTreeMap<AudioStreamKey, StreamAudio<D>>,
    reads: u64,
    /// A block that needs more than a scaled budget still gets up to the unscaled one
    /// ([`ByteBudget::holding`]).
    pub byte_budget: ByteBudget,
    /// Bytes the windows hold after the last [`Self::prepare`].
    pub retained_bytes: u64,
    /// The most bytes the windows held after any [`Self::prepare`].
    pub peak_bytes: u64,
}

impl<D: WindowedAudioDecoder> WindowedAudioSources<D> {
    /// Windows at `sample_rate` within `byte_budget`, opening source streams with `open` as the
    /// mix first reads them.
    #[must_use]
    pub fn new(sample_rate: u32, byte_budget: impl Into<ByteBudget>, open: OpenAudio<D>) -> Self {
        Self {
            sample_rate,
            open,
            streams: BTreeMap::new(),
            reads: 0,
            byte_budget: byte_budget.into(),
            retained_bytes: 0,
            peak_bytes: 0,
        }
    }

    /// Decodes what `needs` reads, plus the interpolation margin, and drops unneeded windows.
    /// Streams that have to seek decode at the same time where the budget holds the most they need.
    ///
    /// # Errors
    /// Fails with `RESOURCE_LIMIT` when the windows cannot fit the budget, and with the
    /// decoder's error or a cancellation otherwise; of several failing streams, the first by
    /// [`AudioStreamKey`] gives the error.
    pub fn prepare(
        &mut self,
        needs: &[alpha2_engine::AudioNeed],
        cancel: &CancelToken,
    ) -> Result<(), AudioWindowError> {
        let mut ranges = BTreeMap::<AudioStreamKey, Vec<(i64, i64)>>::new();
        for need in needs {
            let start = ticks_to_samples(need.source_range.start().ticks(), self.sample_rate)
                .saturating_sub(AUDIO_INTERPOLATION_MARGIN)
                .max(0);
            let end = ticks_to_samples_ceil(need.source_range.end().ticks(), self.sample_rate)
                .saturating_add(AUDIO_INTERPOLATION_MARGIN);
            if end > start {
                ranges
                    .entry((need.source_id.clone(), need.stream))
                    .or_default()
                    .push((start, end));
            }
        }
        let least = ranges.iter().fold(0_u64, |bytes, (source, spans)| {
            let channels = self.streams.get(source).map_or(1, |stream| stream.channels);
            spans.iter().fold(bytes, |bytes, &(start, end)| {
                bytes.saturating_add(sample_bytes(end.saturating_sub(start), channels))
            })
        });
        let budget = self.byte_budget.holding(least);
        if least > budget {
            return Err(AudioWindowError::ResourceLimit(format!(
                "the audio mix needs at least {least} bytes of decoded audio at once, over the {budget} byte audio window budget"
            )));
        }
        for (source, stream) in &mut self.streams {
            if !ranges.contains_key(source) {
                stream.drop_windows();
            }
        }
        self.read_streams(ranges, budget, cancel)?;
        self.close_idle_decoders();
        self.retained_bytes = self.window_bytes();
        if self.retained_bytes > budget {
            return Err(AudioWindowError::ResourceLimit(format!(
                "decoded audio window exceeds {budget} byte budget"
            )));
        }
        self.peak_bytes = self.peak_bytes.max(self.retained_bytes);
        Ok(())
    }

    fn read_streams(
        &mut self,
        mut ranges: BTreeMap<AudioStreamKey, Vec<(i64, i64)>>,
        budget: u64,
        cancel: &CancelToken,
    ) -> Result<(), AudioWindowError> {
        for source in ranges.keys() {
            if !self.streams.contains_key(source) {
                self.streams.insert(source.clone(), StreamAudio::default());
            }
        }
        let mut reads = Vec::with_capacity(ranges.len());
        let mut seeking = 0_usize;
        for (source, stream) in &mut self.streams {
            let Some(spans) = ranges.remove(source).map(merge_sample_ranges) else {
                continue;
            };
            let read = WindowRead {
                source,
                sample_rate: self.sample_rate,
                open: &self.open,
                cancel,
                number: self.reads,
            };
            self.reads += spans.len() as u64;
            seeking += usize::from(stream.has_to_seek(&spans));
            reads.push(StreamRead {
                most_bytes: stream.most_bytes_reading(&spans, self.sample_rate),
                stream,
                read,
                spans,
                outcome: Ok(()),
            });
        }
        if seeking > 1 {
            let threads = seeking.min(streams_decoding_at_once());
            let no_read_can_exceed_its_share = most_bytes(&reads) <= budget;
            if threads > 1 && no_read_can_exceed_its_share {
                return read_at_once(reads, budget, threads);
            }
        }
        read_in_turn(reads, budget)
    }

    fn close_idle_decoders(&mut self) {
        let idle = |decoder: &StreamDecoder<D>| decoder.filling == Filling::Nothing;
        let mut last_used = self
            .streams
            .values()
            .flat_map(|stream| &stream.decoders)
            .filter(|decoder| idle(decoder))
            .map(|decoder| decoder.last_used)
            .collect::<Vec<_>>();
        if let Some(over) = last_used
            .len()
            .checked_sub(IDLE_DECODERS_OF_ALL_STREAMS + 1)
        {
            let (_, &mut newest_closed, _) = last_used.select_nth_unstable(over);
            for stream in self.streams.values_mut() {
                stream
                    .decoders
                    .retain(|decoder| !idle(decoder) || decoder.last_used > newest_closed);
            }
        }
        self.streams
            .retain(|_, stream| !stream.windows.is_empty() || !stream.decoders.is_empty());
    }

    fn window_bytes(&self) -> u64 {
        window_bytes(self.streams.values().flat_map(|stream| &stream.windows))
    }

    /// The decoded samples held of a source stream, one block for each range the mix last read.
    pub fn windows(&self, source: &AudioStreamKey) -> impl Iterator<Item = &AudioBlock> {
        self.streams
            .get(source)
            .into_iter()
            .flat_map(|stream| &stream.windows)
            .map(|window| &window.samples)
    }

    /// Windows over the same source streams with none open, within the same budget. They decode on
    /// their own and leave these windows as they are.
    #[must_use]
    pub fn fork(&self) -> Self {
        Self {
            sample_rate: self.sample_rate,
            open: Arc::clone(&self.open),
            streams: BTreeMap::new(),
            reads: 0,
            byte_budget: self.byte_budget,
            retained_bytes: 0,
            peak_bytes: 0,
        }
    }

    /// Opens source streams with `open` from now on and keeps the windows and decoders of the
    /// sources `keep` names; the others are dropped and open again when the mix reads them.
    pub fn rebind(&mut self, open: OpenAudio<D>, keep: impl Fn(&SourceId) -> bool) {
        self.open = open;
        self.streams.retain(|(source, _), _| keep(source));
        self.retained_bytes = self.window_bytes();
    }

    /// The most decoded audio the windows held at once.
    #[must_use]
    pub const fn peak_bytes(&self) -> u64 {
        self.peak_bytes
    }
}

impl<D: WindowedAudioDecoder> AudioBlockProvider for WindowedAudioSources<D> {
    /// Windows are decoded in whole decoder blocks, so one can run past the start of another; the
    /// first window holding the read's start is not always the one that holds the read.
    fn block(
        &self,
        source: &SourceId,
        stream: Option<u32>,
        start_sample: i64,
        frames: usize,
    ) -> Option<AudioSpan<'_>> {
        let request_end = start_sample.saturating_add(i64::try_from(frames).unwrap_or(i64::MAX));
        let spans = self
            .streams
            .get(&(source.clone(), stream))?
            .windows
            .iter()
            .filter(|window| {
                start_sample >= window.covered_start
                    && (start_sample < window.end() || window.ended)
            })
            .map(|window| AudioSpan {
                block: &window.samples,
                starts_source: window.covered_start < window.samples.start_sample,
                ends_source: window.ended,
            });
        let mut first = None;
        for span in spans {
            if span.covers(start_sample, request_end) {
                return Some(span);
            }
            first.get_or_insert(span);
        }
        first
    }
}

/// `ranges` sorted, with overlapping and touching ones merged.
#[must_use]
pub fn merge_sample_ranges(mut ranges: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    ranges.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match merged.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    merged
}

/// Samples per channel `block` holds.
#[must_use]
pub fn audio_block_frames(block: &AudioBlock) -> i64 {
    block
        .channels
        .first()
        .and_then(|channel| i64::try_from(channel.len()).ok())
        .unwrap_or(0)
}

fn sample_bytes(frames: i64, channels: usize) -> u64 {
    u64::try_from(frames)
        .unwrap_or(u64::MAX)
        .saturating_mul(u64::try_from(channels).unwrap_or(u64::MAX))
        .saturating_mul(4)
}

fn streams_decoding_at_once() -> usize {
    #[cfg(test)]
    if let Some(streams) = tests::STREAMS_AT_ONCE.get() {
        return streams;
    }
    std::thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .min(MOST_STREAMS_DECODING_AT_ONCE)
}

fn window_bytes<'a>(windows: impl IntoIterator<Item = &'a SourceWindow>) -> u64 {
    windows.into_iter().fold(0_u64, |bytes, window| {
        bytes.saturating_add(audio_block_bytes(&window.samples))
    })
}

/// Bytes `block`'s 32-bit samples take.
#[must_use]
pub fn audio_block_bytes(block: &AudioBlock) -> u64 {
    block.channels.iter().fold(0_u64, |bytes, channel| {
        bytes.saturating_add(
            u64::try_from(channel.len())
                .unwrap_or(u64::MAX)
                .saturating_mul(4),
        )
    })
}

/// # Errors
/// Fails when the format changes or `block` does not start exactly where `window` ends.
pub fn append_audio_block(
    window: &mut AudioBlock,
    block: AudioBlock,
) -> Result<(), AudioWindowError> {
    if window.sample_rate != block.sample_rate || window.channels.len() != block.channels.len() {
        return Err(AudioWindowError::Broken(
            "decoded audio format changed inside a source".to_owned(),
        ));
    }
    if block.start_sample
        != window
            .start_sample
            .saturating_add(audio_block_frames(window))
    {
        return Err(AudioWindowError::Broken(
            "decoded audio has an unreported gap or overlap inside AudioSpan".to_owned(),
        ));
    }
    for (output, input) in window.channels.iter_mut().zip(block.channels) {
        output.extend(input);
    }
    Ok(())
}

/// Drops what `window` holds before `requested_start`.
pub fn trim_audio_window(window: &mut AudioBlock, requested_start: i64) {
    let window_start = window.start_sample;
    let discard = usize::try_from(requested_start.saturating_sub(window_start).max(0))
        .unwrap_or(usize::MAX)
        .min(window.channels.first().map_or(0, Vec::len));
    if discard == 0 {
        return;
    }
    for channel in &mut window.channels {
        channel.drain(..discard.min(channel.len()));
    }
    window.start_sample = window_start.saturating_add(i64::try_from(discard).unwrap_or(i64::MAX));
}

/// Rounds toward negative infinity.
#[must_use]
pub fn ticks_to_samples(ticks: i64, sample_rate: u32) -> i64 {
    ticks
        .saturating_mul(i64::from(sample_rate))
        .div_euclid(TICKS_PER_SECOND)
}

/// Rounds up.
#[must_use]
pub fn ticks_to_samples_ceil(ticks: i64, sample_rate: u32) -> i64 {
    let numerator = i128::from(ticks).saturating_mul(i128::from(sample_rate));
    let denominator = i128::from(TICKS_PER_SECOND);
    let samples =
        numerator.div_euclid(denominator) + i128::from(numerator.rem_euclid(denominator) != 0);
    i64::try_from(samples).unwrap_or(i64::MAX)
}

/// Rounds up; a zero rate is treated as 1.
#[must_use]
pub fn samples_to_ticks_ceil(samples: i64, sample_rate: u32) -> i64 {
    let numerator = i128::from(samples).saturating_mul(i128::from(TICKS_PER_SECOND));
    let denominator = i128::from(sample_rate.max(1));
    let ticks =
        numerator.div_euclid(denominator) + i128::from(numerator.rem_euclid(denominator) != 0);
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

impl<D: WindowedAudioDecoder> crate::project_audio::ProjectAudioSources
    for WindowedAudioSources<D>
{
    fn prepare(
        &mut self,
        needs: &[alpha2_engine::AudioNeed],
        cancel: &CancelToken,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        Self::prepare(self, needs, cancel).map_err(Into::into)
    }

    fn peak_bytes(&self) -> u64 {
        Self::peak_bytes(self)
    }

    fn fork(&self) -> Option<Self> {
        Some(Self::fork(self))
    }
}

/// A stream behind a mix's audio windows.
impl WindowedAudioDecoder for alpha2_host_media::audio_stream::AudioStream {
    fn channels(&self) -> usize {
        Self::channels(self)
    }

    fn speakers(&self) -> SpeakerLayout {
        Self::speakers(self)
    }
}

#[cfg(test)]
#[path = "audio_windows_tests.rs"]
mod tests;
