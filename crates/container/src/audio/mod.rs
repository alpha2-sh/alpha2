//! Demuxers for audio-only files: WAV, MP3, ADTS AAC, native FLAC and Ogg.
//!
//! Each file holds one track. Packets, timestamps and skip-samples follow `FFmpeg`'s demuxer and
//! parser for the format, so a host on this layer times audio the way the `FFmpeg` hosts do.

use std::io::{Read, Seek, SeekFrom};

use alpha2_media::{Speaker, SpeakerLayout};
use bytes::Bytes;

use crate::{
    AudioTrack, ContainerFormat, ContainerReader, DemuxError, Packet, Source, TrackId, TrackInfo,
    TrackKind,
};

pub(crate) mod adts;
pub(crate) mod crc;
pub(crate) mod eac3;
pub(crate) mod flac;
pub mod layout;
pub(crate) mod mpeg;
pub(crate) mod ogg;
pub(crate) mod places;
pub(crate) mod preroll;
mod wav;
mod wav_write;

pub use mpeg::{MP3_HEAD_BYTES, MP3_TAIL_BYTES, Mp3Edges};
pub use ogg::ogg_is_chained;
pub use wav_write::{
    WavShape, WavTooLong, WavWriter, derived_wave_layout, float_wave_header, wave_channel_layout,
};

#[cfg(test)]
mod layout_tests;
#[cfg(test)]
mod tests;

/// The id of the one track of an audio-only file.
const TRACK: TrackId = TrackId(1);

/// Opens an audio-only file of `format`, which [`crate::sniff`] found in its first bytes.
pub(crate) fn open(
    format: ContainerFormat,
    source: Box<dyn Source>,
) -> Result<Box<dyn ContainerReader>, DemuxError> {
    let mut input = Input::new(source)?;
    match format {
        ContainerFormat::Wav => wav::open(input),
        ContainerFormat::Adts => adts::open(input, 0),
        ContainerFormat::Flac => flac::open(input, 0),
        ContainerFormat::Ogg => ogg::open(input),
        ContainerFormat::Mp3 => {
            // An ID3v2 tag may precede any raw stream, as FFmpeg reads it for every format.
            let start = skip_id3v2(&mut input, 0)?;
            let head = input.peek(start, 4096)?.to_vec();
            match crate::sniff(&head) {
                Ok(ContainerFormat::Adts) => adts::open(input, start),
                Ok(ContainerFormat::Flac) => flac::open(input, start),
                _ => mpeg::open(input, start),
            }
        }
        ContainerFormat::Mp4 | ContainerFormat::Matroska => Err(DemuxError::Unsupported(format!(
            "{format:?} is not an audio-only format"
        ))),
    }
}

/// Random access to a source through a read-ahead window.
pub(crate) struct Input<'a> {
    source: Box<dyn Source + 'a>,
    len: u64,
    window: Vec<u8>,
    start: u64,
    header: Vec<u8>,
    header_start: u64,
    reads_only_headers: bool,
}

/// Bytes read around a request.
pub(crate) const WINDOW: usize = 1 << 18;
const HEADER_WINDOW: usize = 1 << 12;
/// Bytes kept before a request.
const BEHIND: u64 = 1 << 14;

impl<'a> Input<'a> {
    pub(crate) fn new(mut source: Box<dyn Source + 'a>) -> Result<Self, DemuxError> {
        let len = source.seek(SeekFrom::End(0))?;
        Ok(Self {
            source,
            len,
            window: Vec::new(),
            start: 0,
            header: Vec::new(),
            header_start: 0,
            reads_only_headers: false,
        })
    }

    pub(crate) fn set_reads_only_headers(&mut self, on: bool) {
        self.reads_only_headers = on;
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    fn load_tail(&mut self) -> Result<(), DemuxError> {
        let start = self.len.saturating_sub(WINDOW as u64);
        self.peek(start + BEHIND, 1).map(|_| ())
    }

    /// Up to `count` bytes at `pos`; fewer at the end of the file.
    pub(crate) fn peek(&mut self, pos: u64, count: usize) -> Result<&[u8], DemuxError> {
        if pos >= self.len {
            return Ok(&[]);
        }
        let count = count.min(usize::try_from(self.len - pos).unwrap_or(usize::MAX));
        let end = pos + count as u64;
        if pos < self.start || end > self.start + self.window.len() as u64 {
            if self.reads_only_headers && count <= HEADER_WINDOW {
                return self.peek_header(pos, count);
            }
            // Keep a little before `pos`, as scans step back to the frame they started from.
            let start = pos.saturating_sub(BEHIND);
            let behind = usize::try_from(pos - start).unwrap_or(0);
            let size = (behind + count)
                .max(WINDOW)
                .min(usize::try_from(self.len - start).unwrap_or(usize::MAX));
            // A window grown for one large read goes back to its usual size for the next.
            if self.window.capacity() > size.max(WINDOW) {
                self.window = Vec::new();
            }
            fill(self.source.as_mut(), start, size, &mut self.window)?;
            self.start = start;
        }
        let offset = usize::try_from(pos - self.start)
            .unwrap_or(usize::MAX)
            .min(self.window.len());
        let available = self.window.len().saturating_sub(offset).min(count);
        Ok(&self.window[offset..offset + available])
    }

    fn peek_header(&mut self, pos: u64, count: usize) -> Result<&[u8], DemuxError> {
        let end = pos + count as u64;
        if pos < self.header_start || end > self.header_start + self.header.len() as u64 {
            let size = HEADER_WINDOW.min(usize::try_from(self.len - pos).unwrap_or(usize::MAX));
            fill(self.source.as_mut(), pos, size, &mut self.header)?;
            self.header_start = pos;
        }
        let offset = usize::try_from(pos - self.header_start).unwrap_or(usize::MAX);
        let rest = self.header.get(offset..).unwrap_or_default();
        Ok(&rest[..count.min(rest.len())])
    }

    /// Exactly `count` bytes at `pos`.
    pub(crate) fn exact(&mut self, pos: u64, count: usize) -> Result<&[u8], DemuxError> {
        let bytes = self.peek(pos, count)?;
        if bytes.len() < count {
            return Err(DemuxError::Invalid(format!(
                "the file ends inside a {count}-byte structure at byte {pos}"
            )));
        }
        Ok(bytes)
    }
}

fn fill(
    source: &mut dyn Source,
    start: u64,
    size: usize,
    into: &mut Vec<u8>,
) -> Result<(), DemuxError> {
    into.clear();
    into.reserve_exact(size);
    let read = source
        .seek(SeekFrom::Start(start))
        .and_then(|_| source.take(size as u64).read_to_end(into));
    if let Err(error) = read {
        into.clear();
        return Err(error.into());
    }
    Ok(())
}

/// The size of an `ID3v2` tag starting with `head`, header and footer included.
pub(crate) fn id3v2_len(head: &[u8]) -> Option<u64> {
    if head.len() < 10
        || &head[..3] != b"ID3"
        || head[3] == 0xff
        || head[4] == 0xff
        || head[6..10].iter().any(|byte| byte & 0x80 != 0)
    {
        return None;
    }
    let size = head[6..10]
        .iter()
        .fold(0_u64, |size, byte| (size << 7) | u64::from(*byte));
    let footer = if head[5] & 0x10 == 0 { 0 } else { 10 };
    Some(10 + size + footer)
}

/// The position after the `ID3v2` tags that start at `pos`.
pub(crate) fn skip_id3v2(input: &mut Input, mut pos: u64) -> Result<u64, DemuxError> {
    while let Some(len) = id3v2_len(input.peek(pos, 10)?) {
        pos += len;
    }
    Ok(pos)
}

/// `a * b / c` rounded to nearest, halves away from zero (`av_rescale`).
pub(crate) fn rescale(a: i64, b: i64, c: i64) -> i64 {
    let product = i128::from(a) * i128::from(b);
    let c = i128::from(c.max(1));
    let rounded = if product < 0 {
        -((-product + c / 2) / c)
    } else {
        (product + c / 2) / c
    };
    i64::try_from(rounded).unwrap_or(if rounded < 0 { i64::MIN } else { i64::MAX })
}

/// `a * b / c` rounded down.
pub(crate) fn rescale_down(a: i64, b: i64, c: i64) -> i64 {
    let rounded = (i128::from(a) * i128::from(b)).div_euclid(i128::from(c.max(1)));
    i64::try_from(rounded).unwrap_or(if rounded < 0 { i64::MIN } else { i64::MAX })
}

/// The speakers a WAVE channel mask names, in bit order, when it names `channels` of them.
pub(crate) fn speakers_from_mask(mask: u64, channels: u32) -> Option<SpeakerLayout> {
    if mask.count_ones() != channels {
        return None;
    }
    let speakers = (0..64)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(Speaker::from_ffmpeg_channel)
        .collect::<Vec<_>>();
    SpeakerLayout::new(&speakers)
}

/// The speakers of Vorbis's coded channel order (also Opus mapping family 1) for 1 to 8 channels.
#[must_use]
pub fn vorbis_order(channels: u32) -> Option<SpeakerLayout> {
    use Speaker::{
        BackCenter, BackLeft, BackRight, FrontCenter, FrontLeft, FrontRight, LowFrequency,
        SideLeft, SideRight,
    };
    let speakers: &[Speaker] = match channels {
        1 => &[FrontCenter],
        2 => &[FrontLeft, FrontRight],
        3 => &[FrontLeft, FrontCenter, FrontRight],
        4 => &[FrontLeft, FrontRight, BackLeft, BackRight],
        5 => &[FrontLeft, FrontCenter, FrontRight, BackLeft, BackRight],
        6 => &[
            FrontLeft,
            FrontCenter,
            FrontRight,
            BackLeft,
            BackRight,
            LowFrequency,
        ],
        7 => &[
            FrontLeft,
            FrontCenter,
            FrontRight,
            SideLeft,
            SideRight,
            BackCenter,
            LowFrequency,
        ],
        8 => &[
            FrontLeft,
            FrontCenter,
            FrontRight,
            SideLeft,
            SideRight,
            BackLeft,
            BackRight,
            LowFrequency,
        ],
        _ => return None,
    };
    SpeakerLayout::new(speakers)
}

/// Facts of the one track of an audio-only file.
pub(crate) struct Facts {
    pub(crate) timescale: u32,
    pub(crate) duration: Option<i64>,
    pub(crate) language: Option<String>,
    pub(crate) title: Option<String>,
    pub(crate) audio: AudioTrack,
}

impl Facts {
    fn track(self) -> TrackInfo {
        TrackInfo {
            id: TRACK,
            kind: TrackKind::Audio,
            timescale: self.timescale,
            duration: self.duration,
            language: self.language,
            title: self.title,
            default: false,
            enabled: true,
            video: None,
            audio: Some(self.audio),
        }
    }
}

/// A packet before it is tied to the track.
pub(crate) struct Frame {
    pub(crate) pts: i64,
    pub(crate) duration: i64,
    pub(crate) data: Bytes,
    pub(crate) discard: (u32, u32),
}

/// Splits a file into packets from a restorable state.
pub(crate) trait Framer: Send + 'static {
    /// Everything [`Framer::next`] depends on, so a seek can resume anywhere a scan has been.
    type State: Clone + Send;

    fn state(&self) -> Self::State;

    fn restore(&mut self, state: Self::State);

    /// Whether packet durations already leave out the end discard, as `FFmpeg` times Ogg.
    const TRIMMED_DURATIONS: bool = false;

    /// The next packet in decode order. Its data may be left empty when `data` is false.
    fn next(&mut self, input: &mut Input, data: bool) -> Result<Option<Frame>, DemuxError>;

    /// A state at a packet starting at or before `pts` and its `pts`, when the file has an index.
    fn hint(
        &mut self,
        _input: &mut Input,
        _pts: i64,
    ) -> Result<Option<(i64, Self::State)>, DemuxError> {
        Ok(None)
    }

    fn description(&self) -> u32 {
        0
    }

    fn part_start(&self) -> i64 {
        i64::MIN
    }

    fn checked_header_end(&self) -> Option<i64> {
        None
    }

    fn end_needs_every_frame(&self) -> bool {
        false
    }

    /// A state at a packet around byte `from`, from which packets get the times a walk from the
    /// start gives them; `None` when the format has none there.
    fn resume_near(
        &mut self,
        _input: &mut Input,
        _from: u64,
    ) -> Result<Option<Self::State>, DemuxError> {
        Ok(None)
    }
}

const FIRST_TAIL_SPAN: u64 = 1 << 12;

/// Packets between two entries of a reader's seek index.
const INDEX_STRIDE: u32 = 32;

/// A reader over a [`Framer`] that indexes the packets it passes so later seeks resume nearby.
pub(crate) struct ScanReader<F: Framer> {
    input: Input<'static>,
    tracks: [TrackInfo; 1],
    parts: Vec<TrackInfo>,
    framer: F,
    start: F::State,
    index: Vec<(i64, F::State)>,
    since_index: u32,
}

impl<F: Framer> ScanReader<F> {
    pub(crate) fn new(input: Input<'static>, facts: Facts, framer: F) -> Self {
        Self::of(input, facts.track(), Vec::new(), framer)
    }

    pub(crate) fn of_parts(input: Input<'static>, parts: Vec<Facts>, framer: F) -> Self {
        let parts = parts.into_iter().map(Facts::track).collect::<Vec<_>>();
        Self::of(input, parts[0].clone(), parts, framer)
    }

    fn of(input: Input<'static>, track: TrackInfo, parts: Vec<TrackInfo>, framer: F) -> Self {
        let start = framer.state();
        Self {
            input,
            tracks: [track],
            parts,
            framer,
            start,
            index: Vec::new(),
            since_index: 0,
        }
    }

    fn next_frame(&mut self, data: bool) -> Result<Option<Frame>, DemuxError> {
        let before = self.framer.state();
        let frame = self.framer.next(&mut self.input, data)?;
        if let Some(frame) = &frame {
            self.since_index += 1;
            let plays_from = frame.pts.max(self.framer.part_start());
            let later = self.index.last().is_none_or(|(pts, _)| plays_from > *pts);
            if self.since_index >= INDEX_STRIDE && later {
                self.index.push((plays_from, before));
                self.since_index = 0;
            }
        }
        Ok(frame)
    }
}

impl<F: Framer> ScanReader<F> {
    fn end_after_discard(&self, frame: &Frame) -> i64 {
        let end = frame.pts.saturating_add(frame.duration);
        if F::TRIMMED_DURATIONS {
            return end;
        }
        let [track] = &self.tracks;
        let rate = track.audio.as_ref().map_or(0, |audio| audio.sample_rate);
        end.saturating_sub(rescale(
            i64::from(frame.discard.1),
            i64::from(track.timescale),
            i64::from(rate),
        ))
    }

    fn unindexed_end_from_here(&mut self) -> Result<Option<i64>, DemuxError> {
        let mut latest = None;
        while let Some(frame) = self.framer.next(&mut self.input, false)? {
            latest = latest.max(Some(self.end_after_discard(&frame)));
        }
        Ok(latest)
    }

    fn walked_end(&mut self) -> Result<Option<i64>, DemuxError> {
        self.framer.restore(self.start.clone());
        self.since_index = 0;
        let mut latest = None;
        while let Some(frame) = self.next_frame(false)? {
            latest = latest.max(Some(self.end_after_discard(&frame)));
        }
        Ok(latest)
    }
}

impl<F: Framer> ContainerReader for ScanReader<F> {
    fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    fn seek(&mut self, track: TrackId, pts: i64) -> Result<Option<i64>, DemuxError> {
        if track != TRACK {
            return Err(DemuxError::NoSuchTrack(track.0));
        }
        let entry = self.index.partition_point(|(entry, _)| *entry <= pts);
        let mut from = match entry.checked_sub(1) {
            Some(entry) => Some(self.index[entry].clone()),
            None => None,
        };
        // Within the indexed stretch an entry lies at most a stride before the target.
        let explored = entry < self.index.len();
        if !explored
            && let Some((hinted, state)) = self.framer.hint(&mut self.input, pts)?
            && hinted <= pts
            && from.as_ref().is_none_or(|(indexed, _)| hinted > *indexed)
        {
            from = Some((hinted, state));
        }
        self.framer
            .restore(from.map_or_else(|| self.start.clone(), |(_, state)| state));
        self.since_index = 0;
        let mut best: Option<(i64, F::State)> = None;
        loop {
            let before = self.framer.state();
            let Some(frame) = self.next_frame(false)? else {
                break;
            };
            if frame.pts.max(self.framer.part_start()) > pts && best.is_some() {
                break;
            }
            best = Some((frame.pts, before));
            if frame.pts > pts {
                break;
            }
        }
        Ok(best.map(|(found, state)| {
            self.framer.restore(state);
            found
        }))
    }

    fn next_packet(&mut self, track: TrackId) -> Result<Option<Packet>, DemuxError> {
        if track != TRACK {
            return Err(DemuxError::NoSuchTrack(track.0));
        }
        Ok(self.next_frame(true)?.map(|frame| Packet {
            track: TRACK,
            pts: frame.pts,
            dts: frame.pts,
            duration: frame.duration,
            keyframe: true,
            data: frame.data,
            discard: frame.discard,
            hidden: false,
            description: self.framer.description(),
        }))
    }

    fn description(&mut self, track: TrackId, index: u32) -> Result<TrackInfo, DemuxError> {
        if track != TRACK {
            return Err(DemuxError::NoSuchTrack(track.0));
        }
        let described = match self.parts.as_slice() {
            [] if index == 0 => Some(&self.tracks[0]),
            parts => usize::try_from(index).ok().and_then(|at| parts.get(at)),
        };
        described
            .cloned()
            .ok_or_else(|| DemuxError::Invalid(format!("no sample description {index}")))
    }

    fn descriptions(&self, _track: TrackId) -> Vec<u32> {
        (0..u32::try_from(self.parts.len().max(1)).unwrap_or(u32::MAX)).collect()
    }

    fn parts_stand_alone(&self, _track: TrackId) -> bool {
        !self.parts.is_empty()
    }

    fn end_needs_every_frame(&self) -> bool {
        self.framer.end_needs_every_frame()
    }

    fn presented_end(&mut self, track: TrackId) -> Result<Option<i64>, DemuxError> {
        if track != TRACK {
            return Err(DemuxError::NoSuchTrack(track.0));
        }
        if let Some(end) = self.framer.checked_header_end() {
            return Ok(Some(end));
        }
        self.input.load_tail()?;
        let len = self.input.len();
        let mut span = FIRST_TAIL_SPAN;
        while span < len {
            if let Some(state) = self.framer.resume_near(&mut self.input, len - span)? {
                self.framer.restore(state);
                if let Some(end) = self.unindexed_end_from_here()? {
                    return Ok(Some(end));
                }
            }
            span = span.saturating_mul(4);
        }
        self.walked_end()
    }
}

/// Reads big-endian bit fields, MSB first.
pub(crate) struct Bits<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    /// The next `count` bits (at most 32), or `None` past the end.
    pub(crate) fn read(&mut self, count: u32) -> Option<u32> {
        let mut value = 0_u32;
        for _ in 0..count {
            let byte = *self.bytes.get(self.pos / 8)?;
            let bit = (byte >> (7 - self.pos % 8)) & 1;
            value = (value << 1) | u32::from(bit);
            self.pos += 1;
        }
        Some(value)
    }

    pub(crate) fn align(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }

    pub(crate) fn skip(&mut self, count: usize) {
        self.pos += count;
    }

    pub(crate) fn position(&self) -> usize {
        self.pos
    }
}

/// Writes big-endian bit fields, MSB first.
#[derive(Default)]
pub(crate) struct BitWriter {
    bytes: Vec<u8>,
    bits: usize,
}

impl BitWriter {
    pub(crate) fn write(&mut self, count: u32, value: u32) {
        for bit in (0..count).rev() {
            if self.bits.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if (value >> bit) & 1 != 0 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 0x80 >> (self.bits % 8);
            }
            self.bits += 1;
        }
    }

    pub(crate) fn align(&mut self) {
        self.bits = self.bytes.len() * 8;
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// Opens a file held in memory.
#[cfg(test)]
pub(crate) fn open_bytes(data: Vec<u8>) -> Result<Box<dyn ContainerReader>, DemuxError> {
    crate::open_source(Box::new(std::io::Cursor::new(data)))
}
