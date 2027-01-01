//! A RIFF WAVE writer of 16- and 24-bit integer and 32-bit float PCM.

use std::io::{BufWriter, Seek, SeekFrom, Write};

use alpha2_media::{MAX_AUDIO_CHANNELS, PcmSampleFormat, SpeakerLayout};

use crate::{AudioCodec, ContainerWriter, MuxError, Packet, PcmFormat, TrackId, TrackInfo};

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;
/// The last 14 bytes of `KSDATAFORMAT_SUBTYPE_PCM` and `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT`, whose
/// first two hold the format tag.
const KSDATAFORMAT_SUBTYPE_TAIL: [u8; 14] = [
    0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];
/// Speaker positions a `WAVEFORMATEXTENSIBLE` channel mask names.
const MASK_POSITIONS: u32 = 18;
const WRITE_BUFFER_BYTES: usize = 1 << 20;

/// The channel mask of `speakers` and the order of the planes in a frame, which a mask fixes to its
/// bit order. A default layout that reaches past the 18 positions of a mask gets mask 0, which
/// names none, and its own order.
///
/// # Errors
/// [`MuxError::Unsupported`] for other speakers a mask cannot name: unnamed, repeated, or past its
/// 18 positions.
pub fn wave_channel_layout(speakers: &SpeakerLayout) -> Result<(u32, Vec<usize>), MuxError> {
    let mut order = (0..speakers.channels()).collect::<Vec<_>>();
    let mut mask = 0_u32;
    for speaker in speakers.speakers() {
        let bit = speaker.ffmpeg_channel();
        if bit >= MASK_POSITIONS || mask & (1 << bit) != 0 {
            if SpeakerLayout::default_for(speakers.channels()) == Some(*speakers) {
                return Ok((0, order));
            }
            return Err(MuxError::Unsupported(format!(
                "a WAVE channel mask cannot say the speakers {}",
                speakers.describe()
            )));
        }
        mask |= 1 << bit;
    }
    order.sort_by_key(|plane| speakers.speakers()[*plane].ffmpeg_channel());
    Ok((mask, order))
}

/// [`wave_channel_layout`] of sound derived from another file: speakers a mask cannot name get mask
/// 0, which names no positions, and their own order.
#[must_use]
pub fn derived_wave_layout(speakers: &SpeakerLayout) -> (u32, Vec<usize>) {
    wave_channel_layout(speakers).unwrap_or_else(|_| (0, (0..speakers.channels()).collect()))
}

/// The PCM of a RIFF WAVE file, whose size fields hold 32 bits.
///
/// 16-bit samples of mono or stereo have the plain `fmt ` chunk of 16 bytes. All others have
/// `WAVE_FORMAT_EXTENSIBLE` with the channel mask, and float samples a `fact` chunk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WavShape {
    /// Frames per second.
    pub sample_rate: u32,
    /// Channels per frame.
    pub channels: u16,
    /// How a sample is stored.
    pub samples: PcmSampleFormat,
    /// The speakers of the channels, as [`wave_channel_layout`] gives them.
    pub channel_mask: u32,
}

/// More sound than a RIFF WAVE file of its shape holds.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WavTooLong {
    frames: u64,
    most: u64,
    shape: WavShape,
}

impl std::fmt::Display for WavTooLong {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        #[expect(clippy::cast_precision_loss, reason = "a length to read")]
        let hours =
            |frames: u64| frames as f64 / f64::from(self.shape.sample_rate.max(1)) / 3_600.0;
        write!(
            formatter,
            "{:.2} hours of sound in {} channels are more than the 4 GiB a WAV file holds, which \
             are {:.2} hours at {} Hz and {} bits",
            hours(self.frames),
            self.shape.channels,
            hours(self.most),
            self.shape.sample_rate,
            self.shape.samples.bits(),
        )
    }
}

impl std::error::Error for WavTooLong {}

const RIFF_HEADER_BYTES: u32 = 8;
const PLAIN_HEADER_BYTES: u32 = 44;
const EXTENSIBLE_HEADER_BYTES: u32 = 68;
const FACT_BYTES: u32 = 12;

impl WavShape {
    const fn is_plain(self) -> bool {
        const MONO: u32 = 0x4;
        const STEREO: u32 = 0x3;
        matches!(self.samples, PcmSampleFormat::S16)
            && matches!((self.channels, self.channel_mask), (1, MONO) | (2, STEREO))
    }

    const fn is_float(self) -> bool {
        matches!(self.samples, PcmSampleFormat::F32)
    }

    const fn block_align(self) -> u16 {
        self.channels.saturating_mul(self.samples.bits() / 8)
    }

    /// The bytes of [`Self::header`], where the samples start.
    #[must_use]
    pub const fn header_bytes(self) -> u32 {
        if self.is_plain() {
            PLAIN_HEADER_BYTES
        } else if self.is_float() {
            EXTENSIBLE_HEADER_BYTES + FACT_BYTES
        } else {
            EXTENSIBLE_HEADER_BYTES
        }
    }

    /// The zero bytes that follow `data_bytes` bytes of samples: RIFF chunks start at even
    /// offsets, and the size of a chunk does not count its pad byte.
    #[must_use]
    pub const fn pad_bytes(data_bytes: u32) -> u32 {
        data_bytes % 2
    }

    /// The bytes of the `data` chunk of `frames` frames.
    ///
    /// # Errors
    /// [`WavTooLong`] when the file's RIFF size would pass 32 bits.
    pub fn data_bytes(self, frames: u64) -> Result<u32, WavTooLong> {
        self.data_bytes_within(frames, u32::MAX)
    }

    /// [`Self::data_bytes`] with a RIFF size of at most `riff_limit`.
    ///
    /// # Errors
    /// [`WavTooLong`] when the file's RIFF size would pass the limit.
    pub fn data_bytes_within(self, frames: u64, riff_limit: u32) -> Result<u32, WavTooLong> {
        let room = riff_limit.saturating_sub(self.header_bytes() - RIFF_HEADER_BYTES);
        let even_room = u64::from(room - room % 2);
        let frame = u64::from(self.block_align());
        let most = even_room / frame.max(1);
        frames
            .checked_mul(frame)
            .filter(|_| frames <= most)
            .and_then(|bytes| u32::try_from(bytes).ok())
            .ok_or(WavTooLong {
                frames,
                most,
                shape: self,
            })
    }

    /// Everything before the samples of a file of `data_bytes` bytes of them.
    #[must_use]
    pub fn header(self, data_bytes: u32) -> Vec<u8> {
        let riff_size = data_bytes
            .saturating_add(Self::pad_bytes(data_bytes))
            .saturating_add(self.header_bytes() - RIFF_HEADER_BYTES);
        let block_align = self.block_align();
        let byte_rate = self.sample_rate.saturating_mul(u32::from(block_align));
        let sample_format = if self.is_float() {
            WAVE_FORMAT_IEEE_FLOAT
        } else {
            WAVE_FORMAT_PCM
        };
        let (fmt_size, tag) = if self.is_plain() {
            (16_u32, sample_format)
        } else {
            (40, WAVE_FORMAT_EXTENSIBLE)
        };
        let bits = self.samples.bits();
        let mut header = Vec::with_capacity(self.header_bytes() as usize);
        header.extend_from_slice(b"RIFF");
        header.extend_from_slice(&riff_size.to_le_bytes());
        header.extend_from_slice(b"WAVEfmt ");
        header.extend_from_slice(&fmt_size.to_le_bytes());
        header.extend_from_slice(&tag.to_le_bytes());
        header.extend_from_slice(&self.channels.to_le_bytes());
        header.extend_from_slice(&self.sample_rate.to_le_bytes());
        header.extend_from_slice(&byte_rate.to_le_bytes());
        header.extend_from_slice(&block_align.to_le_bytes());
        header.extend_from_slice(&bits.to_le_bytes());
        if !self.is_plain() {
            header.extend_from_slice(&22_u16.to_le_bytes());
            header.extend_from_slice(&bits.to_le_bytes());
            header.extend_from_slice(&self.channel_mask.to_le_bytes());
            header.extend_from_slice(&sample_format.to_le_bytes());
            header.extend_from_slice(&KSDATAFORMAT_SUBTYPE_TAIL);
        }
        if self.is_float() {
            let frames = data_bytes / u32::from(block_align.max(1));
            header.extend_from_slice(b"fact");
            header.extend_from_slice(&4_u32.to_le_bytes());
            header.extend_from_slice(&frames.to_le_bytes());
        }
        header.extend_from_slice(b"data");
        header.extend_from_slice(&data_bytes.to_le_bytes());
        header
    }

    fn of(track: &TrackInfo) -> Result<Self, MuxError> {
        let audio = track
            .audio
            .as_ref()
            .ok_or_else(|| MuxError::Unsupported("a WAVE file holds audio only".into()))?;
        let AudioCodec::Pcm(pcm) = audio.codec else {
            return Err(MuxError::Unsupported(format!(
                "a WAVE file holds PCM, not {:?}",
                audio.codec
            )));
        };
        let integer = |bits| PcmFormat {
            bits,
            float: false,
            big_endian: false,
            signed: true,
        };
        let samples = match pcm {
            _ if pcm == integer(16) => PcmSampleFormat::S16,
            _ if pcm == integer(24) => PcmSampleFormat::S24,
            PcmFormat {
                bits: 32,
                float: true,
                big_endian: false,
                ..
            } => PcmSampleFormat::F32,
            other => {
                return Err(MuxError::Unsupported(format!(
                    "this WAVE writer takes 16- and 24-bit integer and 32-bit float little-endian PCM, not {other:?}"
                )));
            }
        };
        let channels = usize::try_from(audio.channels).unwrap_or(usize::MAX);
        let speakers = match audio.speakers {
            Some(speakers) if speakers.channels() == channels => speakers,
            Some(speakers) => {
                return Err(MuxError::Invalid(format!(
                    "{channels} channels with the speakers {}",
                    speakers.describe()
                )));
            }
            None => SpeakerLayout::default_for(channels).ok_or_else(|| {
                MuxError::Unsupported(format!("a WAVE file of {channels} channels"))
            })?,
        };
        if audio.sample_rate == 0 || channels == 0 || channels > MAX_AUDIO_CHANNELS {
            return Err(MuxError::Unsupported(format!(
                "a WAVE file of {channels} channels at {} Hz",
                audio.sample_rate
            )));
        }
        let (channel_mask, _) = wave_channel_layout(&speakers)?;
        Ok(Self {
            sample_rate: audio.sample_rate,
            channels: u16::try_from(channels).unwrap_or(u16::MAX),
            samples,
            channel_mask,
        })
    }
}

trait Sink: Write + Seek + Send {}

impl<W: Write + Seek + Send> Sink for W {}

/// A writer of one PCM track into a RIFF WAVE file.
///
/// Packets carry interleaved frames in the order [`wave_channel_layout`] gives, each starting
/// where the last ended.
pub struct WavWriter {
    sink: Box<dyn Sink>,
    shape: Option<WavShape>,
    data_bytes: u32,
    frames: i64,
}

impl WavWriter {
    /// A writer into `file`, open for writing.
    #[must_use]
    pub fn create(file: std::fs::File) -> Self {
        Self::new(BufWriter::with_capacity(WRITE_BUFFER_BYTES, file))
    }

    /// A writer into any writable and seekable `sink`, starting at its offset 0.
    pub fn new<W: Write + Seek + Send + 'static>(sink: W) -> Self {
        Self {
            sink: Box::new(sink),
            shape: None,
            data_bytes: 0,
            frames: 0,
        }
    }
}

impl ContainerWriter for WavWriter {
    fn add_track(&mut self, track: &TrackInfo) -> Result<TrackId, MuxError> {
        if self.shape.is_some() {
            return Err(MuxError::Invalid("a WAVE file holds one track".into()));
        }
        let shape = WavShape::of(track)?;
        self.sink.seek(SeekFrom::Start(0))?;
        self.sink.write_all(&shape.header(0))?;
        self.shape = Some(shape);
        Ok(TrackId(1))
    }

    fn write(&mut self, packet: Packet) -> Result<(), MuxError> {
        let shape = self
            .shape
            .ok_or_else(|| MuxError::Invalid("a packet before the track".into()))?;
        if packet.track != TrackId(1) {
            return Err(MuxError::Invalid(format!(
                "a packet of track {} in a WAVE file",
                packet.track.0
            )));
        }
        let align = usize::from(shape.block_align());
        if !packet.data.len().is_multiple_of(align) {
            return Err(MuxError::Invalid(format!(
                "{} bytes are not whole frames of {align}",
                packet.data.len()
            )));
        }
        if packet.pts != self.frames {
            return Err(MuxError::Invalid(format!(
                "a packet at sample {} after {} samples",
                packet.pts, self.frames
            )));
        }
        let packet_frames = i64::try_from(packet.data.len() / align).unwrap_or(i64::MAX);
        let frames = self.frames.saturating_add(packet_frames);
        let data_bytes = shape
            .data_bytes(u64::try_from(frames).unwrap_or(u64::MAX))
            .map_err(|error| MuxError::Unsupported(error.to_string()))?;
        self.sink.write_all(&packet.data)?;
        self.data_bytes = data_bytes;
        self.frames = frames;
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<(), MuxError> {
        let shape = self
            .shape
            .ok_or_else(|| MuxError::Invalid("a WAVE file without its track".into()))?;
        let pad = WavShape::pad_bytes(self.data_bytes);
        self.sink.write_all(&vec![0; pad as usize])?;
        self.sink.seek(SeekFrom::Start(0))?;
        self.sink.write_all(&shape.header(self.data_bytes))?;
        self.sink.flush()?;
        Ok(())
    }
}
