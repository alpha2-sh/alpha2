//! Emit records, which a plugin passes to `emit` one batch per call.
//!
//! A batch is records back to back. Each record is an 8-byte header (`u8` tag, `u8` 0, `u16`
//! output index in the descriptor's `outputs`, `u32` body length) and its body. Integers and floats
//! are little-endian and unaligned.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Header tag of a [`Record::Sample`].
pub const SAMPLE: u8 = 1;
/// Header tag of a [`Record::Word`].
pub const WORD: u8 = 2;
/// Header tag of a [`Record::Interval`].
pub const INTERVAL: u8 = 3;
/// Header tag of a [`Record::AudioBlock`].
pub const AUDIO_BLOCK: u8 = 4;
/// Header tag of a [`Record::MaskFrame`].
pub const MASK_FRAME: u8 = 5;

/// `format` of a [`Record::MaskFrame`].
pub mod mask_format {
    /// One byte per pixel, full range `0..=255` (0 background, 255 foreground).
    pub const LUMA8: u32 = 0;
}

/// Byte length of the common emit record header.
pub const RECORD_HEADER_BYTES: usize = 8;
/// Byte length of a [`Record::AudioBlock`] body header before its samples.
pub const AUDIO_BLOCK_HEADER_BYTES: usize = 20;
/// Byte length of a [`Record::MaskFrame`] body header before its pixels.
pub const MASK_FRAME_HEADER_BYTES: usize = 20;

/// Default frame cap for [`Limits::max_audio_frames`].
pub const DEFAULT_MAX_AUDIO_FRAMES: usize = 65_536;
/// Default channel cap for [`Limits::max_audio_channels`]: the engine's channel limit.
pub const DEFAULT_MAX_AUDIO_CHANNELS: usize = 24;
/// Default pixel cap for [`Limits::max_mask_pixels`].
pub const DEFAULT_MAX_MASK_PIXELS: usize = 2048 * 2048;

/// Length of a text field that is absent.
const ABSENT: u32 = u32::MAX;

/// One emitted value, by output index.
#[derive(Clone, Debug, PartialEq)]
pub enum Record {
    /// A sample of a `points`, `scalars` or `similarity` output; `None` is a lost channel.
    Sample {
        /// Index in the descriptor's `outputs`.
        output: u16,
        /// Ticks on the input's clock.
        time: i64,
        /// One per channel component.
        values: Vec<Option<f32>>,
    },
    /// A word of a `words` output.
    Word {
        /// Index in the descriptor's `outputs`.
        output: u16,
        /// Ticks on the input's clock.
        start: i64,
        /// Ticks on the input's clock.
        end: i64,
        /// The word.
        text: String,
        /// Who said it.
        speaker: Option<String>,
    },
    /// An interval of an `intervals` output.
    Interval {
        /// Index in the descriptor's `outputs`.
        output: u16,
        /// Ticks on the input's clock.
        start: i64,
        /// Ticks on the input's clock.
        end: i64,
        /// What the interval is.
        label: Option<String>,
        /// How sure the extractor is.
        score: Option<f32>,
    },
    /// A planar block of an `audio` output.
    AudioBlock {
        /// Index in the descriptor's `outputs`.
        output: u16,
        /// First sample's index at `rate` from the clock's zero.
        start_sample: i64,
        /// Frames in the block.
        frames: u32,
        /// Samples per second.
        rate: u32,
        /// Channels in the block.
        channels: u32,
        /// `frames * channels` planar samples, channel after channel.
        samples: Vec<f32>,
    },
    /// A frame of a `video_matte` output.
    MaskFrame {
        /// Index in the descriptor's `outputs`.
        output: u16,
        /// Ticks on the input's clock.
        time: i64,
        /// Width in pixels (must be even and non-zero for session validation).
        width: u32,
        /// Height in pixels (must be even and non-zero for session validation).
        height: u32,
        /// Pixel format, a [`mask_format`] constant.
        format: u32,
        /// `width * height` tightly packed bytes, rows top first.
        data: Vec<u8>,
    },
}

impl Record {
    /// Index in the descriptor's `outputs`.
    #[must_use]
    pub const fn output(&self) -> u16 {
        match self {
            Self::Sample { output, .. }
            | Self::Word { output, .. }
            | Self::Interval { output, .. }
            | Self::AudioBlock { output, .. }
            | Self::MaskFrame { output, .. } => *output,
        }
    }
}

/// Why a batch could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordError {
    /// Index of the record that could not be read.
    pub index: usize,
    /// What is wrong with it.
    pub reason: &'static str,
}

impl fmt::Display for RecordError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "record {}: {}", self.index, self.reason)
    }
}

impl core::error::Error for RecordError {}

/// Appends `record` to `out`.
///
/// # Panics
/// When a body or text is longer than `u32::MAX` bytes, an audio block's `samples.len()` does not
/// equal `frames * channels`, or a mask frame's `data.len()` does not equal `width * height`.
pub fn encode(record: &Record, out: &mut Vec<u8>) {
    let header = out.len();
    let tag = match record {
        Record::Sample { .. } => SAMPLE,
        Record::Word { .. } => WORD,
        Record::Interval { .. } => INTERVAL,
        Record::AudioBlock { .. } => AUDIO_BLOCK,
        Record::MaskFrame { .. } => MASK_FRAME,
    };
    out.extend_from_slice(&[tag, 0]);
    out.extend_from_slice(&record.output().to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    let body = out.len();
    match record {
        Record::Sample { time, values, .. } => {
            out.extend_from_slice(&time.to_le_bytes());
            out.extend_from_slice(&length(values.len()).to_le_bytes());
            for word in values.chunks(32) {
                let lost = word
                    .iter()
                    .enumerate()
                    .filter(|(_, value)| value.is_none())
                    .fold(0_u32, |mask, (bit, _)| mask | 1 << bit);
                out.extend_from_slice(&lost.to_le_bytes());
            }
            for value in values {
                out.extend_from_slice(&value.unwrap_or(0.0).to_le_bytes());
            }
        }
        Record::Word {
            start,
            end,
            text,
            speaker,
            ..
        } => {
            out.extend_from_slice(&start.to_le_bytes());
            out.extend_from_slice(&end.to_le_bytes());
            out.extend_from_slice(&length(text.len()).to_le_bytes());
            out.extend_from_slice(&optional_length(speaker.as_deref()).to_le_bytes());
            out.extend_from_slice(text.as_bytes());
            out.extend_from_slice(speaker.as_deref().unwrap_or_default().as_bytes());
        }
        Record::Interval {
            start,
            end,
            label,
            score,
            ..
        } => {
            out.extend_from_slice(&start.to_le_bytes());
            out.extend_from_slice(&end.to_le_bytes());
            out.extend_from_slice(&u32::from(score.is_some()).to_le_bytes());
            out.extend_from_slice(&score.unwrap_or(0.0).to_le_bytes());
            out.extend_from_slice(&optional_length(label.as_deref()).to_le_bytes());
            out.extend_from_slice(label.as_deref().unwrap_or_default().as_bytes());
        }
        Record::AudioBlock {
            start_sample,
            frames,
            rate,
            channels,
            samples,
            ..
        } => {
            assert_eq!(
                u64::try_from(samples.len()).ok(),
                u64::from(*frames).checked_mul(u64::from(*channels)),
                "audio block sample count must equal frames * channels"
            );
            out.extend_from_slice(&start_sample.to_le_bytes());
            out.extend_from_slice(&frames.to_le_bytes());
            out.extend_from_slice(&rate.to_le_bytes());
            out.extend_from_slice(&channels.to_le_bytes());
            for sample in samples {
                out.extend_from_slice(&sample.to_le_bytes());
            }
        }
        Record::MaskFrame {
            time,
            width,
            height,
            format,
            data,
            ..
        } => {
            assert_eq!(
                u64::try_from(data.len()).ok(),
                u64::from(*width).checked_mul(u64::from(*height)),
                "mask frame byte count must equal width * height"
            );
            out.extend_from_slice(&time.to_le_bytes());
            out.extend_from_slice(&width.to_le_bytes());
            out.extend_from_slice(&height.to_le_bytes());
            out.extend_from_slice(&format.to_le_bytes());
            out.extend_from_slice(data);
        }
    }
    let size = length(out.len() - body).to_le_bytes();
    out[header + 4..header + 8].copy_from_slice(&size);
}

fn length(len: usize) -> u32 {
    u32::try_from(len)
        .ok()
        .filter(|len| *len != ABSENT)
        .expect("record field too long")
}

fn optional_length(text: Option<&str>) -> u32 {
    text.map_or(ABSENT, |text| length(text.len()))
}

/// Bounds on one record, checked before anything is allocated for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The most values one sample may carry.
    pub max_values: usize,
    /// The most bytes one text may have.
    pub max_text_bytes: usize,
    /// The most frames one audio block may carry.
    pub max_audio_frames: usize,
    /// The most channels one audio block may carry.
    pub max_audio_channels: usize,
    /// The most pixels one mask frame may carry.
    pub max_mask_pixels: usize,
}

impl Limits {
    /// No bound beyond the batch's own length.
    pub const NONE: Self = Self {
        max_values: usize::MAX,
        max_text_bytes: usize::MAX,
        max_audio_frames: usize::MAX,
        max_audio_channels: usize::MAX,
        max_mask_pixels: usize::MAX,
    };
}

/// Reads a batch one record at a time, ending after the first error.
///
/// # Errors
/// Each item is an error for a record with an unknown tag, a nonzero reserved byte, a body that
/// ends early or has bytes left over, text that is not UTF-8, or a value count or text length
/// past `limits`.
pub fn records(batch: &[u8], limits: Limits) -> impl Iterator<Item = Result<Record, RecordError>> {
    Records {
        rest: batch,
        index: 0,
        limits,
    }
}

/// Reads a whole batch.
///
/// # Errors
/// The first record [`records`] refuses with [`Limits::NONE`].
pub fn decode(batch: &[u8]) -> Result<Vec<Record>, RecordError> {
    records(batch, Limits::NONE).collect()
}

struct Records<'a> {
    rest: &'a [u8],
    index: usize,
    limits: Limits,
}

impl Iterator for Records<'_> {
    type Item = Result<Record, RecordError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let record = self.read();
        self.index += 1;
        if record.is_err() {
            self.rest = &[];
        }
        Some(record)
    }
}

/// Header of one encoded record, parsed without allocating its body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordHeader {
    /// Record kind tag ([`SAMPLE`], [`WORD`], [`INTERVAL`], [`AUDIO_BLOCK`], or [`MASK_FRAME`]).
    pub tag: u8,
    /// Index in the descriptor's `outputs`.
    pub output: u16,
    /// Length of the record body in bytes.
    pub body_len: usize,
}

/// Splits one encoded record from the front of `rest` into its header, body slice, and remaining
/// bytes without allocating.
///
/// # Errors
/// Returns [`RecordError`] when the header is truncated, its reserved byte is nonzero, or the
/// body extends past `rest`.
pub fn split_record(
    rest: &[u8],
    index: usize,
) -> Result<(RecordHeader, &[u8], &[u8]), RecordError> {
    let fail = |reason| RecordError { index, reason };
    let mut header = Reader(rest);
    let tag = header.u8().ok_or(fail("the header ends early"))?;
    let reserved = header.u8().ok_or(fail("the header ends early"))?;
    let output = header.u16().ok_or(fail("the header ends early"))?;
    let body_len = header.u32().ok_or(fail("the header ends early"))? as usize;
    if reserved != 0 {
        return Err(fail("the reserved header byte is not 0"));
    }
    let body = header
        .take(body_len)
        .ok_or(fail("the body is shorter than its length"))?;
    Ok((
        RecordHeader {
            tag,
            output,
            body_len,
        },
        body,
        header.0,
    ))
}

/// Decodes a record body previously split by [`split_record`].
///
/// # Errors
/// Returns [`RecordError`] when the tag is unknown, a field is truncated or trailing, text is not
/// UTF-8, or a field exceeds `limits`.
pub fn decode_body(
    header: RecordHeader,
    body: &[u8],
    index: usize,
    limits: Limits,
) -> Result<Record, RecordError> {
    let fail = |reason| RecordError { index, reason };
    let mut reader = Reader(body);
    let record = match header.tag {
        SAMPLE => reader.sample(header.output, limits),
        WORD => reader.word(header.output, limits),
        INTERVAL => reader.interval(header.output, limits),
        AUDIO_BLOCK => reader.audio_block(header.output, limits),
        MASK_FRAME => reader.mask_frame(header.output, limits),
        _ => Err("unknown record tag"),
    }
    .map_err(fail)?;
    if !reader.0.is_empty() {
        return Err(fail("the body is longer than its fields"));
    }
    Ok(record)
}

impl Records<'_> {
    fn read(&mut self) -> Result<Record, RecordError> {
        let (header, body, rest) = split_record(self.rest, self.index)?;
        self.rest = rest;
        decode_body(header, body, self.index, self.limits)
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        if self.0.len() < count {
            return None;
        }
        let (taken, rest) = self.0.split_at(count);
        self.0 = rest;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|[byte]| byte)
    }

    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }

    fn i64(&mut self) -> Option<i64> {
        self.array().map(i64::from_le_bytes)
    }

    fn f32(&mut self) -> Option<f32> {
        self.array().map(f32::from_le_bytes)
    }

    fn text(&mut self, len: u32, limits: Limits) -> Result<Option<String>, &'static str> {
        if len == ABSENT {
            return Ok(None);
        }
        if len as usize > limits.max_text_bytes {
            return Err("a text is longer than the host takes");
        }
        let bytes = self.take(len as usize).ok_or("a text runs past the body")?;
        core::str::from_utf8(bytes)
            .map(|text| Some(String::from(text)))
            .map_err(|_| "a text is not UTF-8")
    }

    fn sample(&mut self, output: u16, limits: Limits) -> Result<Record, &'static str> {
        const SHORT: &str = "the sample's fields end early";
        let time = self.i64().ok_or(SHORT)?;
        let count = self.u32().ok_or(SHORT)? as usize;
        if count > limits.max_values {
            return Err("a sample has more values than the host takes");
        }
        // Every value takes at least 4 bytes, so a count the body cannot hold is refused before
        // anything is allocated for it.
        if count > self.0.len() / 4 {
            return Err(SHORT);
        }
        let mut lost = Vec::with_capacity(count.div_ceil(32));
        for _ in 0..count.div_ceil(32) {
            lost.push(self.u32().ok_or(SHORT)?);
        }
        let mut values = Vec::with_capacity(count);
        for index in 0..count {
            let value = self.f32().ok_or(SHORT)?;
            let is_lost = lost[index / 32] >> (index % 32) & 1 == 1;
            values.push((!is_lost).then_some(value));
        }
        if lost
            .last()
            .is_some_and(|mask| !count.is_multiple_of(32) && mask >> (count % 32) != 0)
        {
            return Err("a lost mask marks a value past the count");
        }
        Ok(Record::Sample {
            output,
            time,
            values,
        })
    }

    fn word(&mut self, output: u16, limits: Limits) -> Result<Record, &'static str> {
        const SHORT: &str = "the word's fields end early";
        let start = self.i64().ok_or(SHORT)?;
        let end = self.i64().ok_or(SHORT)?;
        let text_len = self.u32().ok_or(SHORT)?;
        let speaker_len = self.u32().ok_or(SHORT)?;
        let text = self.text(text_len, limits)?.ok_or("a word has no text")?;
        let speaker = self.text(speaker_len, limits)?;
        Ok(Record::Word {
            output,
            start,
            end,
            text,
            speaker,
        })
    }

    fn interval(&mut self, output: u16, limits: Limits) -> Result<Record, &'static str> {
        const SHORT: &str = "the interval's fields end early";
        let start = self.i64().ok_or(SHORT)?;
        let end = self.i64().ok_or(SHORT)?;
        let flags = self.u32().ok_or(SHORT)?;
        let score = self.f32().ok_or(SHORT)?;
        let label_len = self.u32().ok_or(SHORT)?;
        if flags > 1 {
            return Err("unknown interval flags");
        }
        let label = self.text(label_len, limits)?;
        Ok(Record::Interval {
            output,
            start,
            end,
            label,
            score: (flags == 1).then_some(score),
        })
    }

    fn audio_block(&mut self, output: u16, limits: Limits) -> Result<Record, &'static str> {
        const SHORT: &str = "the audio block's fields end early";
        let start_sample = self.i64().ok_or(SHORT)?;
        let frames = self.u32().ok_or(SHORT)?;
        let rate = self.u32().ok_or(SHORT)?;
        let channels = self.u32().ok_or(SHORT)?;
        if frames as usize > limits.max_audio_frames {
            return Err("an audio block has more frames than the host takes");
        }
        if channels as usize > limits.max_audio_channels {
            return Err("an audio block has more channels than the host takes");
        }
        let count = usize::try_from(u64::from(frames) * u64::from(channels))
            .ok()
            .filter(|&count| count <= self.0.len() / 4)
            .ok_or(SHORT)?;
        let mut samples = Vec::with_capacity(count);
        for _ in 0..count {
            samples.push(self.f32().ok_or(SHORT)?);
        }
        Ok(Record::AudioBlock {
            output,
            start_sample,
            frames,
            rate,
            channels,
            samples,
        })
    }

    fn mask_frame(&mut self, output: u16, limits: Limits) -> Result<Record, &'static str> {
        const SHORT: &str = "the mask frame's fields end early";
        let time = self.i64().ok_or(SHORT)?;
        let width = self.u32().ok_or(SHORT)?;
        let height = self.u32().ok_or(SHORT)?;
        let format = self.u32().ok_or(SHORT)?;
        if format != mask_format::LUMA8 {
            return Err("unknown mask frame format");
        }
        let pixels = u64::from(width) * u64::from(height);
        if pixels > limits.max_mask_pixels as u64 {
            return Err("a mask frame has more pixels than the host takes");
        }
        let len = usize::try_from(pixels).map_err(|_| SHORT)?;
        let data = self.take(len).ok_or(SHORT)?.to_vec();
        Ok(Record::MaskFrame {
            output,
            time,
            width,
            height,
            format,
            data,
        })
    }
}
