//! Encoder sessions behind traits, and the sink that turns an export's pictures and mixed audio
//! into a container's tracks.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alpha2_container::{
    AudioCodec, ContainerWriter, Packet, TrackId, TrackInfo, TrackKind, VideoCodec, VideoTrack,
};
use alpha2_media::{
    CancelToken, ColorMetadata, EncodeError, EncoderRefusal, Orientation, PixelLayout,
    SpeakerLayout, VideoRateControl,
};
use alpha2_time::FrameRate;
use bytes::Bytes;

use crate::rate_control::AppliedRateControl;
pub use crate::sound_lane::SoundLane;
use crate::sound_lane::{NextSound, SoundEnd, SoundQueue};
use crate::video_stream::Submit;

/// One plane of a rendered picture.
#[derive(Clone, Debug, Default)]
pub struct PlaneBuffer {
    /// The rows, `stride` bytes apart.
    pub bytes: Vec<u8>,
    /// Bytes between rows.
    pub stride: usize,
    /// Width in samples.
    pub width: u32,
    /// Height in rows.
    pub height: u32,
}

/// What a video encoder is asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoEncodeConfig {
    /// The codec.
    pub codec: alpha2_media::VideoCodec,
    /// Picture width in pixels.
    pub width: u32,
    /// Picture height in pixels.
    pub height: u32,
    /// Frames per second.
    pub frame_rate: FrameRate,
    /// The planes each frame arrives in.
    pub layout: PixelLayout,
    /// The rate control the export resolved.
    pub rate: VideoRateControl,
    /// The color the bitstream is tagged with.
    pub color: ColorMetadata,
    /// Frames between forced keyframes.
    pub keyframe_interval: u32,
    /// Ask for a software encoder (a retry after a hardware encoder failed).
    pub software: bool,
}

/// One encoded frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedPacket {
    /// Presentation time, in the session's time units.
    pub pts: i64,
    /// Decode time, in the same units.
    pub dts: i64,
    /// A sync sample.
    pub keyframe: bool,
    /// The frame, as the container stores it (length-prefixed NAL units for H.264 and HEVC).
    pub data: Bytes,
}

/// What an encoder session had on a receive.
#[derive(Debug)]
pub enum EncodePoll {
    /// A packet.
    Packet(EncodedPacket),
    /// Nothing yet.
    Pending,
    /// Input ended and every packet was given.
    Drained,
}

/// One video encoder session, used from one thread at a time.
///
/// A session the platform takes away fails the encoder unless the backend can resume it in place
/// with the same configuration record, as `VideoToolbox` can and Android `MediaCodec` cannot.
pub trait VideoEncodeBackend: Send {
    /// The encoder's name, for reports.
    fn name(&self) -> &str;

    /// Whether it runs on hardware.
    fn hardware(&self) -> bool;

    /// The encoders that refused the configuration before this one took it, in the order they
    /// were tried. The default has none.
    fn refused(&self) -> &[EncoderRefusal] {
        &[]
    }

    /// Units per second of the timestamps it takes and gives.
    fn timescale(&self) -> u32;

    /// Queues a frame at `pts` whose planes are in the configured layout.
    ///
    /// # Errors
    /// A failed encoder.
    fn submit(
        &mut self,
        pts: i64,
        planes: &[PlaneBuffer],
        keyframe: bool,
    ) -> Result<Submit, EncodeError>;

    /// Takes an encoded packet, in decode order. With `wait`, blocks briefly for one. Once it
    /// answers [`EncodePoll::Drained`] it keeps answering it.
    ///
    /// # Errors
    /// A failed encoder.
    fn receive(&mut self, wait: bool) -> Result<EncodePoll, EncodeError>;

    /// Finishes every frame submitted so far without ending the input, so none is inside the
    /// session while the app is away. The default does nothing.
    ///
    /// # Errors
    /// A failed encoder.
    fn settle(&mut self) -> Result<(), EncodeError> {
        Ok(())
    }

    /// No more frames follow.
    ///
    /// # Errors
    /// A failed encoder.
    fn finish_input(&mut self) -> Result<(), EncodeError>;

    /// The decoder configuration record (`avcC`, `hvcC`, `av1C`), once the first packet is out.
    fn codec_private(&self) -> Option<Bytes>;

    /// Which form of the rate control the encoder runs.
    fn applied_rate_control(&self) -> AppliedRateControl;

    /// The encoder's pool, when it lends buffers the renderer draws frames into instead of
    /// taking planes. The default lends none.
    fn lender(&mut self) -> Option<&mut dyn PoolLender> {
        None
    }
}

/// A buffer of an encoder's input pool lent for one frame. Dropping it unsubmitted gives it and
/// its place among the encoder's frames in flight back.
pub struct LentBuffer {
    surface: usize,
    generation: u64,
    most_out: usize,
    owner: Box<dyn std::any::Any + Send>,
}

impl std::fmt::Debug for LentBuffer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LentBuffer")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl LentBuffer {
    /// A lent `surface` (the platform's buffer, such as a `CVPixelBufferRef`) of pool
    /// `generation`, out of at most `most_out` the encoder has out at once; `owner` holds the
    /// buffer and is the lender's to take back.
    #[must_use]
    pub fn new(
        surface: *mut std::ffi::c_void,
        generation: u64,
        most_out: usize,
        owner: Box<dyn std::any::Any + Send>,
    ) -> Self {
        Self {
            surface: surface.addr(),
            generation,
            most_out,
            owner,
        }
    }

    /// The platform's buffer, valid while this lives.
    #[must_use]
    pub fn surface(&self) -> *mut std::ffi::c_void {
        std::ptr::without_provenance_mut(self.surface)
    }

    /// The pool it came from: a replaced encoder session has a new pool and a new generation.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// The most buffers the encoder has out at once, lent or encoding.
    #[must_use]
    pub const fn most_out(&self) -> usize {
        self.most_out
    }

    /// What holds the buffer, for the lender that made it.
    #[must_use]
    pub fn into_owner(self) -> Box<dyn std::any::Any + Send> {
        self.owner
    }
}

/// What a lend gave.
#[derive(Debug)]
pub enum Lend {
    /// A buffer for the next frame.
    Buffer(LentBuffer),
    /// The encoder holds as many frames as it may; take its packets and ask again.
    Busy,
}

/// An encoder's input pool lending buffers to render into.
pub trait PoolLender {
    /// A buffer for the next frame. A lent buffer counts as in flight from here, so
    /// [`Self::encode_lent`] never waits.
    ///
    /// # Errors
    /// A failed encoder.
    fn lend(&mut self) -> Result<Lend, EncodeError>;

    /// Encodes the frame drawn into `buffer`, at `pts`.
    ///
    /// # Errors
    /// A buffer this pool did not lend, or a failed encoder.
    fn encode_lent(
        &mut self,
        pts: i64,
        buffer: LentBuffer,
        keyframe: bool,
    ) -> Result<(), EncodeError>;
}

/// Opens video encoder sessions.
pub trait VideoEncoders: Send + Sync {
    /// A session for `config`.
    ///
    /// # Errors
    /// [`EncodeError::EncodersRefused`] naming every encoder tried.
    fn open(&self, config: &VideoEncodeConfig) -> Result<Box<dyn VideoEncodeBackend>, EncodeError>;
}

/// What an audio encoder is asked for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioEncodeConfig {
    /// The codec.
    pub codec: alpha2_media::AudioCodec,
    /// The project's sample rate, which the audio arrives at.
    pub project_rate: u32,
    /// The speakers, one plane each.
    pub speakers: SpeakerLayout,
    /// Bits per second.
    pub bitrate: u32,
}

/// One audio encoder session, used from one thread at a time.
pub trait AudioEncodeBackend: Send {
    /// The encoder's name, for reports.
    fn name(&self) -> &str;

    /// The rate it encodes at.
    fn sample_rate(&self) -> u32;

    /// Samples per channel in each frame it takes.
    fn frame_size(&self) -> usize;

    /// The bits per second it encodes at: the configured rate, or the nearest the encoder takes.
    fn bitrate(&self) -> u32;

    /// Queues one frame of planar samples starting at sample `pts` of the encoded stream; only
    /// the last frame may be short.
    ///
    /// # Errors
    /// A failed encoder.
    fn submit(&mut self, pts: i64, planes: &[Vec<f32>]) -> Result<Submit, EncodeError>;

    /// Takes an encoded packet, timestamps in samples at [`Self::sample_rate`] counted from the
    /// first decoded sample, priming included. Once it answers [`EncodePoll::Drained`] it keeps
    /// answering it.
    ///
    /// # Errors
    /// A failed encoder.
    fn receive(&mut self, wait: bool) -> Result<EncodePoll, EncodeError>;

    /// No more frames follow.
    ///
    /// # Errors
    /// A failed encoder.
    fn finish_input(&mut self) -> Result<(), EncodeError>;

    /// The codec's setup data (`AudioSpecificConfig`, `OpusHead`), once known.
    fn codec_private(&self) -> Option<Bytes>;

    /// Samples of priming at the start of the decoded stream, which the container's edit list
    /// skips.
    fn priming(&self) -> u32;
}

/// Opens audio encoder sessions.
pub trait AudioEncoders: Send + Sync {
    /// A session for `config`.
    ///
    /// # Errors
    /// [`EncodeError::EncodersRefused`] naming every encoder tried.
    fn open(&self, config: &AudioEncodeConfig) -> Result<Box<dyn AudioEncodeBackend>, EncodeError>;
}

/// How long encoders may take no frame and hand out no packet before the sink gives up on them.
pub(crate) const DRAIN_STALL: Duration = Duration::from_secs(10);

/// The most one turn of a wait adds to a stall, so a process frozen inside a wait adds no more.
const STALL_TURN: Duration = Duration::from_millis(100);

/// The time a wait on the encoders has made no progress, added up turn by turn.
pub(crate) struct Stall {
    last: Instant,
    stalled: Duration,
    limit: Duration,
}

impl Stall {
    pub(crate) fn new(limit: Duration) -> Self {
        Self {
            last: Instant::now(),
            stalled: Duration::ZERO,
            limit,
        }
    }

    /// Records one turn of the wait; true once the turns without progress reach the limit.
    pub(crate) fn turn(&mut self, progressed: bool) -> bool {
        let now = Instant::now();
        let spent = now.saturating_duration_since(self.last).min(STALL_TURN);
        self.last = now;
        self.stalled = if progressed {
            Duration::ZERO
        } else {
            self.stalled + spent
        };
        self.stalled >= self.limit
    }
}

/// The container codec of `codec` encoded in `layout`: `ProRes` is 4444 (`ap4h`) with alpha, else
/// 422 HQ (`apch`), as [`crate::codecs::NativeVideoCodec::ProRes`] encodes it.
fn container_video_codec(codec: alpha2_media::VideoCodec, layout: PixelLayout) -> VideoCodec {
    match codec {
        alpha2_media::VideoCodec::H264 => VideoCodec::H264,
        alpha2_media::VideoCodec::Hevc => VideoCodec::Hevc,
        alpha2_media::VideoCodec::Vp9 => VideoCodec::Vp9,
        alpha2_media::VideoCodec::Av1 => VideoCodec::Av1,
        alpha2_media::VideoCodec::Mpeg4Part2 => VideoCodec::Mpeg4Part2,
        alpha2_media::VideoCodec::ProRes => {
            VideoCodec::ProRes(alpha2_container::FourCc(if layout.alpha {
                *b"ap4h"
            } else {
                *b"apch"
            }))
        }
    }
}

pub(crate) fn container_audio_codec(codec: alpha2_media::AudioCodec) -> AudioCodec {
    match codec {
        alpha2_media::AudioCodec::Aac => AudioCodec::Aac,
        alpha2_media::AudioCodec::Opus => AudioCodec::Opus,
    }
}

const HELD_PICTURES: usize = 64 << 20;

const SOUND_LOOK: Duration = Duration::from_millis(100);

/// How far audio written to the container may run ahead of the video written, in seconds.
const AUDIO_LEAD: i64 = 1;

/// Whether audio starting at `start` (in units of `rate` per second) is at most [`AUDIO_LEAD`]
/// past the video packet decoded at `video` (in units of `video_rate`); never before any video.
fn within_lead(start: i64, rate: u32, video: Option<i64>, video_rate: u32) -> bool {
    video.is_some_and(|video| {
        let limit = (i128::from(video) + i128::from(AUDIO_LEAD) * i128::from(video_rate))
            * i128::from(rate);
        i128::from(start) * i128::from(video_rate) <= limit
    })
}

/// Turns an export's pictures and mixed audio into a container's tracks.
///
/// Tracks are added once every encoder has published its configuration record; packets before
/// that wait. The order of the packets in the file follows from their times alone, not from which
/// encoder was faster: before each picture comes the sound up to one second past the picture
/// before it.
pub struct EncodeSink {
    writer: Option<Box<dyn ContainerWriter>>,
    video: Box<dyn VideoEncodeBackend>,
    video_config: VideoEncodeConfig,
    video_track: Option<TrackId>,
    pictures: VecDeque<EncodedPacket>,
    picture_bytes: usize,
    most_picture_bytes: usize,
    pictures_ended: bool,
    /// The decode time of the last video packet written, in the video encoder's units.
    video_written: Option<i64>,
    sound: Option<Arc<SoundQueue>>,
    sound_track: Option<(TrackId, u32)>,
    received: u64,
    /// Stops the waits on a busy encoder.
    cancel: CancelToken,
    stall_limit: Duration,
    /// Frames the video encoder accepted.
    video_frames: u64,
}

impl Drop for EncodeSink {
    fn drop(&mut self) {
        if let Some(sound) = &self.sound {
            sound.close();
        }
    }
}

impl std::fmt::Debug for EncodeSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EncodeSink")
            .field("video", &self.video.name())
            .finish_non_exhaustive()
    }
}

impl EncodeSink {
    /// A sink writing `video` into `writer`, and the lane that encodes its sound when the export
    /// has `audio`; `cancel` stops the sink's waits on a busy encoder and on the sound.
    #[must_use]
    pub fn new(
        writer: Box<dyn ContainerWriter>,
        video: Box<dyn VideoEncodeBackend>,
        video_config: VideoEncodeConfig,
        audio: Option<(Box<dyn AudioEncodeBackend>, AudioEncodeConfig)>,
        cancel: CancelToken,
    ) -> (Self, Option<SoundLane>) {
        let sound = audio.is_some().then(Arc::<SoundQueue>::default);
        let lane = audio
            .zip(sound.clone())
            .map(|((encoder, config), queue)| SoundLane::new(encoder, config, queue));
        let sink = Self {
            writer: Some(writer),
            video,
            video_config,
            video_track: None,
            pictures: VecDeque::new(),
            picture_bytes: 0,
            most_picture_bytes: HELD_PICTURES,
            pictures_ended: false,
            video_written: None,
            sound,
            sound_track: None,
            received: 0,
            cancel,
            stall_limit: DRAIN_STALL,
            video_frames: 0,
        };
        (sink, lane)
    }

    #[cfg(test)]
    const fn with_most_picture_bytes(mut self, bytes: usize) -> Self {
        self.most_picture_bytes = bytes;
        self
    }

    #[cfg(test)]
    fn with_stall_limit(mut self, limit: Duration) -> Self {
        self.stall_limit = limit;
        self
    }

    /// The video encoder's name and the rate control it ran.
    #[must_use]
    pub fn video_encoder(&self) -> (&str, bool, AppliedRateControl) {
        (
            self.video.name(),
            self.video.hardware(),
            self.video.applied_rate_control(),
        )
    }

    fn writer(&mut self) -> Result<&mut Box<dyn ContainerWriter>, EncodeError> {
        self.writer
            .as_mut()
            .ok_or_else(|| EncodeError::Adapter("the output is already finished".into()))
    }

    fn video_info(&self) -> Option<TrackInfo> {
        let private = self.video.codec_private()?;
        let config = &self.video_config;
        Some(TrackInfo {
            id: TrackId(0),
            kind: TrackKind::Video,
            timescale: self.video.timescale(),
            duration: None,
            language: None,
            title: None,
            default: true,
            enabled: true,
            video: Some(VideoTrack {
                codec: container_video_codec(config.codec, config.layout),
                codec_private: private,
                in_band_parameter_sets: false,
                width: config.width,
                height: config.height,
                orientation: Orientation::default(),
                sample_aspect_ratio: None,
                color: Some(config.color),
                clean_aperture: None,
                frame_rate: Some(config.frame_rate),
                alpha: config.layout.alpha,
                reorder_depth: None,
                largest_packet: None,
            }),
            audio: None,
        })
    }

    fn drain(&mut self, wait: bool) -> Result<bool, EncodeError> {
        let drained = loop {
            let received = self.video.receive(wait);
            match received.map_err(|error| self.rejected(error))? {
                EncodePoll::Packet(packet) => {
                    self.received += 1;
                    self.picture_bytes += packet.data.len();
                    self.pictures.push_back(packet);
                }
                EncodePoll::Pending => break false,
                EncodePoll::Drained => break true,
            }
        };
        self.write_packets()?;
        Ok(drained)
    }

    fn add_tracks(&mut self) -> Result<Option<TrackId>, EncodeError> {
        if self.video_track.is_some() {
            return Ok(self.video_track);
        }
        let Some(video) = self.video_info() else {
            return Ok(None);
        };
        let sound = match self.sound.as_ref().map(|sound| sound.track()) {
            Some(None) => return Ok(None),
            Some(track) => track,
            None => None,
        };
        // Containers add every track before the first packet; video is always the first track.
        let track = self.writer()?.add_track(&video)?;
        if let Some(sound) = sound {
            self.sound_track = Some((self.writer()?.add_track(&sound)?, sound.timescale));
        }
        self.video_track = Some(track);
        Ok(self.video_track)
    }

    fn write_packets(&mut self) -> Result<(), EncodeError> {
        if self.sound.as_ref().and_then(|sound| sound.end()) == Some(SoundEnd::Failed) {
            return Err(EncodeError::Adapter(
                "the sound of the export did not finish".into(),
            ));
        }
        let Some(track) = self.add_tracks()? else {
            return Ok(());
        };
        let duration = i64::from(self.video_config.frame_rate.denominator())
            * i64::from(self.video.timescale())
            / i64::from(self.video_config.frame_rate.numerator().max(1));
        while self.write_due_sound()? {
            let Some(packet) = self.pictures.pop_front() else {
                break;
            };
            self.picture_bytes = self.picture_bytes.saturating_sub(packet.data.len());
            self.video_written = Some(packet.dts);
            self.writer()?.write(Packet {
                track,
                pts: packet.pts,
                dts: packet.dts,
                duration,
                keyframe: packet.keyframe,
                data: packet.data,
                discard: (0, 0),
                hidden: false,
                description: 0,
            })?;
        }
        Ok(())
    }

    fn write_due_sound(&mut self) -> Result<bool, EncodeError> {
        let (Some(sound), Some((track, rate))) = (self.sound.clone(), self.sound_track) else {
            return Ok(true);
        };
        let last = self.pictures_ended && self.pictures.is_empty();
        let video_rate = self.video.timescale();
        loop {
            let written = self.video_written;
            let due = |packet: &Packet| last || within_lead(packet.pts, rate, written, video_rate);
            match sound.next_if(due) {
                NextSound::Packet(packet) => self.writer()?.write(Packet { track, ..packet })?,
                NextSound::Later | NextSound::Ended => return Ok(true),
                NextSound::NotYet => return Ok(written.is_none()),
            }
        }
    }

    /// Whether the next picture may be encoded: false while 64 MiB of encoded pictures wait for
    /// the sound beside them.
    #[must_use]
    pub const fn takes_picture(&self) -> bool {
        self.picture_bytes < self.most_picture_bytes
    }

    /// Waits up to `limit` for more of the sound and writes what it lets through.
    ///
    /// # Errors
    /// A sound that failed, or a writer failure.
    pub fn wait_for_sound(&mut self, limit: Duration) -> Result<(), EncodeError> {
        self.write_packets()?;
        if let Some(sound) = &self.sound {
            sound.wait_for_more(limit);
        }
        self.write_packets()
    }

    /// Ends the pictures and drains the video encoder. Frames are refused from here on.
    ///
    /// # Errors
    /// As [`Self::write_frame`]; an encoder that gives no packet for 10 s while draining, or that
    /// never published its configuration.
    pub fn end_pictures(&mut self) -> Result<(), EncodeError> {
        if self.pictures_ended {
            return Ok(());
        }
        let finished = self.video.finish_input();
        finished.map_err(|error| self.rejected(error))?;
        let mut stall = Stall::new(self.stall_limit);
        loop {
            let received = self.received;
            if self.drain(true)? {
                break;
            }
            if stall.turn(self.received != received) {
                return Err(EncodeError::Adapter(format!(
                    "the video encoder gave no packet for {} s while draining",
                    self.stall_limit.as_secs_f64()
                )));
            }
        }
        if self.video_info().is_none() {
            return Err(EncodeError::Adapter(
                "the video encoder published no configuration".into(),
            ));
        }
        self.pictures_ended = true;
        self.write_packets()
    }

    /// Whether the sound is whole, or the export has none.
    #[must_use]
    pub fn has_all_sound(&self) -> bool {
        self.sound
            .as_ref()
            .is_none_or(|sound| sound.end() == Some(SoundEnd::Finished))
    }

    /// Ends the pictures, waits for the end of the sound and closes the output.
    ///
    /// # Errors
    /// As [`Self::end_pictures`] and [`Self::wait_for_sound`]; [`EncodeError::Cancelled`] when the
    /// token is set before the sound ends.
    pub fn finish(mut self) -> Result<(), EncodeError> {
        self.end_pictures()?;
        while !self.has_all_sound() {
            if self.cancel.is_cancelled() {
                return Err(EncodeError::Cancelled);
            }
            self.wait_for_sound(SOUND_LOOK)?;
        }
        self.write_packets()?;
        let writer = self
            .writer
            .take()
            .ok_or_else(|| EncodeError::Adapter("the output is already finished".into()))?;
        writer.finish().map_err(EncodeError::from)
    }
}

impl EncodeSink {
    /// Encodes frame `index` of the export, its planes in the configured layout.
    ///
    /// # Errors
    /// [`EncodeError::EncoderRejected`] for any failure of the video encoder; a writer failure as
    /// it is; a sound that failed; [`EncodeError::Cancelled`] when the token is set while the
    /// encoder is busy; an encoder that takes no frame and gives no packet for 10 s.
    pub fn write_frame(&mut self, index: u64, planes: &[PlaneBuffer]) -> Result<(), EncodeError> {
        let (pts, keyframe) = self.frame_timing(index);
        let mut stall = Stall::new(self.stall_limit);
        loop {
            let submitted = self.video.submit(pts, planes, keyframe);
            match submitted.map_err(|error| self.rejected(error))? {
                Submit::Accepted => break,
                Submit::Busy => self.wait_busy(&mut stall)?,
            }
        }
        self.video_frames += 1;
        self.drain(false).map(|_| ())
    }

    fn frame_timing(&self, index: u64) -> (i64, bool) {
        let rate = self.video_config.frame_rate;
        let pts = i64::try_from(index).unwrap_or(i64::MAX)
            * i64::from(rate.denominator())
            * i64::from(self.video.timescale())
            / i64::from(rate.numerator().max(1));
        let interval = u64::from(self.video_config.keyframe_interval.max(1));
        (pts, index.is_multiple_of(interval))
    }

    /// A buffer of the video encoder's pool for the next frame, waiting while the encoder is
    /// busy as [`Self::write_frame`] does.
    ///
    /// # Errors
    /// As [`Self::write_frame`], and [`EncodeError::Adapter`] when the encoder lends no buffers.
    pub fn lend(&mut self) -> Result<LentBuffer, EncodeError> {
        let mut stall = Stall::new(self.stall_limit);
        loop {
            let lent = self
                .video
                .lender()
                .ok_or_else(|| EncodeError::Adapter("the video encoder lends no buffers".into()))?
                .lend();
            match lent.map_err(|error| self.rejected(error))? {
                Lend::Buffer(buffer) => return Ok(buffer),
                Lend::Busy => self.wait_busy(&mut stall)?,
            }
        }
    }

    /// Encodes frame `index` of the export, drawn into `buffer`, which [`Self::lend`] gave.
    ///
    /// # Errors
    /// As [`Self::write_frame`].
    pub fn write_lent(&mut self, index: u64, buffer: LentBuffer) -> Result<(), EncodeError> {
        let (pts, keyframe) = self.frame_timing(index);
        let encoded = self
            .video
            .lender()
            .ok_or_else(|| EncodeError::Adapter("the video encoder lends no buffers".into()))?
            .encode_lent(pts, buffer, keyframe);
        encoded.map_err(|error| self.rejected(error))?;
        self.video_frames += 1;
        self.drain(false).map(|_| ())
    }

    /// Lets the video encoder finish the frames it holds and takes their packets.
    ///
    /// # Errors
    /// As [`Self::write_frame`].
    pub fn settle(&mut self) -> Result<(), EncodeError> {
        let settled = self.video.settle();
        settled.map_err(|error| self.rejected(error))?;
        self.drain(false).map(|_| ())
    }

    fn wait_busy(&mut self, stall: &mut Stall) -> Result<(), EncodeError> {
        if self.cancel.is_cancelled() {
            return Err(EncodeError::Cancelled);
        }
        let received = self.received;
        self.drain(true)?;
        if stall.turn(self.received != received) {
            return Err(EncodeError::Adapter(format!(
                "the video encoder accepted no frame for {} s",
                self.stall_limit.as_secs_f64()
            )));
        }
        Ok(())
    }

    /// A video encoder failure as one another encoder may not have: anything but a cancel.
    fn rejected(&self, error: EncodeError) -> EncodeError {
        match error {
            EncodeError::Cancelled | EncodeError::EncoderRejected { .. } => error,
            error => EncodeError::EncoderRejected {
                encoder: self.video.name().to_owned(),
                frame: self.video_frames,
                message: error.to_string(),
            },
        }
    }
}

/// Where rendered pictures go: the video encoder.
pub trait VideoSink {
    /// Takes frame `index` at `time`, packed as `layout` in one buffer per plane.
    ///
    /// # Errors
    /// An encoder or output failure.
    fn write_video(
        &mut self,
        index: u64,
        time: alpha2_time::MediaTime,
        layout: PixelLayout,
        planes: &[PlaneBuffer],
    ) -> Result<(), EncodeError>;

    /// Finishes the frames the encoder holds, before the export waits. The default does nothing.
    ///
    /// # Errors
    /// An encoder or output failure.
    fn settle(&mut self) -> Result<(), EncodeError> {
        Ok(())
    }

    /// Whether the sink takes the next picture now. While it does not, the export waits with
    /// [`Self::wait_for_sound`]. The default always does.
    fn takes_picture(&self) -> bool {
        true
    }

    /// Waits up to `limit` for the sound the pictures wait for. The default has none.
    ///
    /// # Errors
    /// A sound that failed, or an output failure.
    fn wait_for_sound(&mut self, _limit: Duration) -> Result<(), EncodeError> {
        Ok(())
    }

    /// The encoder's buffers to render frames into, when it lends them. The default lends none.
    fn lender(&mut self) -> Option<&mut dyn SinkLender> {
        None
    }
}

/// A sink whose encoder lends its input buffers: the renderer draws a frame into one, and the
/// sink encodes it.
pub trait SinkLender {
    /// A buffer for the next frame, waiting while the encoder is busy.
    ///
    /// # Errors
    /// An encoder failure, or an encoder that stays busy.
    fn lend(&mut self) -> Result<LentBuffer, EncodeError>;

    /// Encodes frame `index` at `time`, drawn into `buffer`.
    ///
    /// # Errors
    /// An encoder or output failure.
    fn write_lent(
        &mut self,
        index: u64,
        time: alpha2_time::MediaTime,
        buffer: LentBuffer,
    ) -> Result<(), EncodeError>;
}

impl VideoSink for EncodeSink {
    fn write_video(
        &mut self,
        index: u64,
        _time: alpha2_time::MediaTime,
        _layout: PixelLayout,
        planes: &[PlaneBuffer],
    ) -> Result<(), EncodeError> {
        self.write_frame(index, planes)
    }

    fn settle(&mut self) -> Result<(), EncodeError> {
        Self::settle(self)
    }

    fn takes_picture(&self) -> bool {
        Self::takes_picture(self)
    }

    fn wait_for_sound(&mut self, limit: Duration) -> Result<(), EncodeError> {
        Self::wait_for_sound(self, limit)
    }

    fn lender(&mut self) -> Option<&mut dyn SinkLender> {
        if self.video.lender().is_some() {
            Some(self)
        } else {
            None
        }
    }
}

impl SinkLender for EncodeSink {
    fn lend(&mut self) -> Result<LentBuffer, EncodeError> {
        Self::lend(self)
    }

    fn write_lent(
        &mut self,
        index: u64,
        _time: alpha2_time::MediaTime,
        buffer: LentBuffer,
    ) -> Result<(), EncodeError> {
        Self::write_lent(self, index, buffer)
    }
}

#[cfg(test)]
#[path = "encode_tests.rs"]
mod tests;
