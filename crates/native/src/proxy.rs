//! What a proxy takes from its original besides the picture: each picture's time, and the sound.

use std::collections::VecDeque;
use std::path::Path;

use alpha2_ffmpeg_bridge::DemuxInput;
use alpha2_host_media::remote::SourceLocation;
use alpha2_host_media::request_watch::beat_request;
use alpha2_media::{
    AudioBlock, CancelToken, Container, DecodeError, DecodeEvent, Decoder, EncodeError,
    PcmSampleFormat, SpeakerLayout,
};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND};
use rsmpeg::avcodec::{AVCodec, AVCodecContext, AVCodecParameters, AVPacket};
use rsmpeg::avutil::{AVRational, av_rescale_q, ra};
use rsmpeg::ffi;

use crate::audio_input::{AudioStreamConfig, open_audio_encoder};
use crate::capabilities::NativeAudioCodec;
use crate::convert::{encode_adapter_error, tick_base};
use crate::decode::{fatal_demux_failure, ffmpeg_layout, interrupt_on_cancel, open_input};
use crate::encode::EncodeStageTimings;
use crate::mux::{AudioStream, Muxer, VideoStream};
use crate::partial::{PartialOutput, PublishReport};
use crate::passthrough::CopyError;
use crate::{DecodePolicy, FileFacts, NativeAudioDecoder};

const AAC_BIT_RATE_PER_CHANNEL: u32 = 64_000;
const SOUND_LEAD: i64 = TICKS_PER_SECOND / 10;
const SILENCE_BLOCK_FRAMES: i64 = 4_096;

/// The picture times of a proxy's original, and whether its sound can be copied.
#[derive(Clone, Debug)]
pub struct ProxyOriginal {
    time_base: AVRational,
    starts: Vec<i64>,
    end: i64,
    sound: Option<OriginalSound>,
}

#[derive(Clone, Copy, Debug)]
struct OriginalSound {
    stream: usize,
    sample_rate: u32,
    copyable: bool,
}

impl ProxyOriginal {
    /// Reads every packet of the video and audio streams `source` plays by default.
    ///
    /// # Errors
    /// [`DecodeError::Unsupported`] for a file without video or without a picture, read failures,
    /// and [`DecodeError::Cancelled`].
    pub fn read(
        source: &SourceLocation,
        facts: &FileFacts,
        cancel: &CancelToken,
    ) -> Result<Self, DecodeError> {
        let no_picture = || DecodeError::Unsupported("the file has no picture".to_owned());
        let video = facts.probe.selected_video.ok_or_else(no_picture)?;
        let audio = facts
            .probe
            .selected_audio_stream()
            .and_then(|stream| Some((stream.index, stream.sample_rate?, stream.codec == "aac")));
        let mut input = open_input(source)?;
        interrupt_on_cancel(&input, cancel);
        input.keep_only(
            &[Some(video), audio.map(|(index, ..)| index)]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>(),
        );
        let time_base = input
            .streams()
            .get(video)
            .ok_or(DecodeError::OutOfRange)?
            .time_base;
        let in_mp4 = input
            .iformat()
            .name()
            .to_string_lossy()
            .split(',')
            .any(|name| name == "mp4");
        let mut pictures = PictureScan::default();
        let mut sound = SoundScan::default();
        while let Some(packet) = input
            .read_packet()
            .map_err(|error| fatal_demux_failure(&input, error, cancel))?
        {
            beat_request();
            let stream = usize::try_from(packet.stream_index).ok();
            if stream == Some(video) {
                pictures.push(&packet);
            } else if stream == audio.map(|(index, ..)| index) {
                sound.push(&packet);
            }
        }
        let (time_base, starts, end) = match pictures.finish() {
            Some((starts, end)) => (time_base, starts, end),
            None => evenly_timed(facts).ok_or_else(no_picture)?,
        };
        Ok(Self {
            time_base,
            starts,
            end,
            sound: audio.map(|(stream, sample_rate, aac)| OriginalSound {
                stream,
                sample_rate,
                copyable: aac && in_mp4 && sound.is_whole(),
            }),
        })
    }

    /// When each picture is shown, in order.
    #[must_use]
    pub fn picture_times(&self) -> Vec<MediaTime> {
        self.starts
            .iter()
            .map(|start| MediaTime::from_ticks(av_rescale_q(*start, self.time_base, tick_base())))
            .collect()
    }

    /// The mean rate of the pictures, for an encoder that takes one rate.
    #[must_use]
    pub fn mean_rate(&self) -> FrameRate {
        let seconds = |from: i64, to: i64| {
            #[expect(
                clippy::cast_precision_loss,
                reason = "a file's length in ticks is far below 2^52"
            )]
            let ticks = av_rescale_q(to - from, self.time_base, tick_base()) as f64;
            #[expect(clippy::cast_precision_loss, reason = "120000 is exact")]
            let second = TICKS_PER_SECOND as f64;
            ticks / second
        };
        let (Some(first), Some(last)) = (self.starts.first(), self.starts.last()) else {
            return one_per_second();
        };
        #[expect(
            clippy::cast_precision_loss,
            reason = "a picture count is far below 2^52"
        )]
        let measured = if self.starts.len() > 1 {
            (self.starts.len() - 1) as f64 / seconds(*first, *last)
        } else {
            1.0 / seconds(*first, self.end)
        };
        alpha2_assets::rational_rate(measured).unwrap_or_else(one_per_second)
    }

    fn picture_length(&self, picture: usize) -> i64 {
        let next = self.starts.get(picture + 1).copied().unwrap_or(self.end);
        (next - self.starts[picture]).max(1)
    }

    /// `index` counts decode times in pictures, the first ones before picture zero.
    fn decode_time(&self, index: i64) -> Option<i64> {
        match usize::try_from(index) {
            Ok(index) => self.starts.get(index).copied(),
            Err(_) => self
                .starts
                .first()?
                .checked_add(index.checked_mul(self.picture_length(0))?),
        }
    }
}

fn one_per_second() -> FrameRate {
    FrameRate::new(1, 1).expect("1/1 is a frame rate")
}

fn evenly_timed(facts: &FileFacts) -> Option<(AVRational, Vec<i64>, i64)> {
    let rate = facts.frame_rate?;
    let end = facts.video_end.or(facts.end)?;
    let starts = (0..)
        .map_while(|frame| rate.frame_start(frame))
        .take_while(|time| *time < end)
        .map(MediaTime::ticks)
        .collect::<Vec<_>>();
    (!starts.is_empty()).then(|| (tick_base(), starts, end.ticks()))
}

#[derive(Default)]
struct PictureScan {
    starts: Vec<i64>,
    end: i64,
    before_zero: bool,
    untimed: bool,
}

impl PictureScan {
    fn push(&mut self, packet: &AVPacket) {
        if is_outside_edits(packet) {
            return;
        }
        if packet.pts == ffi::AV_NOPTS_VALUE {
            self.untimed = true;
            return;
        }
        self.end = self
            .end
            .max(packet.pts.saturating_add(packet.duration.max(1)));
        if packet.pts < 0 {
            self.before_zero = true;
        } else {
            self.starts.push(packet.pts);
        }
    }

    fn finish(mut self) -> Option<(Vec<i64>, i64)> {
        if self.untimed {
            return None;
        }
        if self.before_zero && self.end > 0 {
            self.starts.push(0);
        }
        self.starts.sort_unstable();
        self.starts.dedup();
        (!self.starts.is_empty()).then_some((self.starts, self.end))
    }
}

#[derive(Default)]
struct SoundScan {
    heard: bool,
    refused: bool,
}

impl SoundScan {
    fn push(&mut self, packet: &AVPacket) {
        let outside = is_outside_edits(packet);
        self.refused |= packet.pts == ffi::AV_NOPTS_VALUE || (self.heard && outside);
        self.heard |= !outside;
    }

    const fn is_whole(&self) -> bool {
        self.heard && !self.refused
    }
}

fn is_outside_edits(packet: &AVPacket) -> bool {
    packet.flags & ffi::AV_PKT_FLAG_DISCARD.cast_signed() != 0
}

/// What becomes of the original's sound in a proxy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProxySound {
    /// The original's packets, where an MP4 file plays them at the same times; else encoded.
    CopyOrEncode,
    /// Encoded.
    Encode,
    /// Left out.
    Discard,
}

/// A proxy to put together from its encoded pictures and its original.
#[derive(Clone, Copy, Debug)]
pub struct ProxyMux<'a> {
    /// An MP4 file of the original's pictures, one per [`ProxyOriginal::picture_times`], evenly
    /// timed at `frame_rate`.
    pub pictures: &'a Path,
    /// The rate `pictures` is timed at.
    pub frame_rate: FrameRate,
    /// The file the proxy stands for.
    pub source: &'a SourceLocation,
    /// What was read of it.
    pub original: &'a ProxyOriginal,
    /// What becomes of its sound.
    pub sound: ProxySound,
    /// How damaged sound is treated when it is encoded.
    pub decode_policy: DecodePolicy,
}

/// What [`mux_proxy`] wrote.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProxyMuxReport {
    /// `aac` or `pcm-s16`; `None` without sound.
    pub audio_codec: Option<&'static str>,
    /// Whether the sound is the original's packets.
    pub audio_copied: bool,
    /// How the finished file was published.
    pub publish: Option<PublishReport>,
}

/// Writes the MP4 proxy into `output` and publishes it: the encoded pictures at the original's
/// times, with its sound.
///
/// Sound that is not copied keeps the original's sample rate and channels, as AAC or, where AAC
/// has no such rate or channels, as 16-bit PCM.
///
/// # Errors
/// [`CopyError::Read`] for a file that cannot be read, [`CopyError::Write`] for pictures that are
/// not the original's or a failed write, and [`CopyError::Cancelled`].
pub fn mux_proxy(
    proxy: &ProxyMux<'_>,
    output: PartialOutput,
    cancel: &CancelToken,
) -> Result<ProxyMuxReport, CopyError> {
    let mut pictures = open_input(&SourceLocation::from(proxy.pictures))?;
    interrupt_on_cancel(&pictures, cancel);
    pictures.discard_all_but(0);
    let (parameters, encoded_base) = {
        let stream = pictures
            .streams()
            .first()
            .ok_or_else(|| EncodeError::Adapter("the encoded pictures have no stream".into()))?;
        (stream.codecpar().clone(), stream.time_base)
    };
    let mut sound = SoundTrack::open(proxy, cancel)?;
    let mut muxer = Muxer::open_claimed(
        output,
        Container::Mp4,
        VideoStream {
            parameters,
            time_base: proxy.original.time_base,
            copied: true,
        },
        sound.as_ref().map(SoundTrack::stream).transpose()?,
    )?;
    let mut stages = EncodeStageTimings::default();
    let mut timing = PictureTiming::new(proxy);
    while let Some(mut packet) = pictures
        .read_packet()
        .map_err(|error| fatal_demux_failure(&pictures, error, cancel))?
    {
        if cancel.is_cancelled() {
            return Err(CopyError::Cancelled);
        }
        if packet.stream_index != 0 {
            continue;
        }
        timing.place(&mut packet, encoded_base)?;
        if let Some(sound) = sound.as_mut() {
            let at = av_rescale_q(packet.dts, proxy.original.time_base, tick_base());
            sound.write_until(
                at.saturating_add(SOUND_LEAD),
                &mut muxer,
                &mut stages,
                cancel,
            )?;
        }
        muxer.write_video(&mut packet, proxy.original.time_base, &mut stages)?;
    }
    timing.finish()?;
    if let Some(sound) = sound.as_mut() {
        sound.write_until(i64::MAX, &mut muxer, &mut stages, cancel)?;
    }
    muxer.finish_audio()?;
    muxer.write_ready_audio(true, &mut stages)?;
    muxer.close(cancel)?;
    Ok(ProxyMuxReport {
        audio_codec: sound.as_ref().map(SoundTrack::codec),
        audio_copied: matches!(sound, Some(SoundTrack::Copied(_))),
        publish: muxer.publish_report(),
    })
}

struct PictureTiming<'a> {
    original: &'a ProxyOriginal,
    frame: AVRational,
    written: usize,
    first_decode: Option<i64>,
    last_decode: Option<i64>,
}

impl<'a> PictureTiming<'a> {
    fn new(proxy: &ProxyMux<'a>) -> Self {
        Self {
            original: proxy.original,
            frame: ra(
                i32::try_from(proxy.frame_rate.denominator()).unwrap_or(1),
                i32::try_from(proxy.frame_rate.numerator()).unwrap_or(i32::MAX),
            ),
            written: 0,
            first_decode: None,
            last_decode: None,
        }
    }

    fn place(
        &mut self,
        packet: &mut AVPacket,
        encoded_base: AVRational,
    ) -> Result<(), EncodeError> {
        let unexpected =
            || EncodeError::Adapter("the encoded pictures are not the original's".to_owned());
        let on_grid = |time: i64| av_rescale_q(time, encoded_base, self.frame);
        let picture = usize::try_from(on_grid(packet.pts))
            .ok()
            .filter(|picture| *picture < self.original.starts.len())
            .ok_or_else(unexpected)?;
        let shown = self.original.starts[picture];
        let decoded = self
            .original
            .decode_time(on_grid(packet.dts))
            .map(|time| self.last_decode.map_or(time, |last| time.max(last + 1)))
            .filter(|time| *time <= shown)
            .ok_or_else(unexpected)?;
        self.written += 1;
        let first = *self.first_decode.get_or_insert(decoded);
        self.last_decode = Some(decoded);
        // The MP4 muxer takes the length of the track from its last packet's decode time and
        // duration.
        let length = if self.written == self.original.starts.len() {
            (self.original.end - self.original.starts[0] - (decoded - first)).max(1)
        } else {
            self.original.picture_length(picture)
        };
        packet.set_pts(shown);
        packet.set_dts(decoded);
        packet.set_duration(length);
        packet.set_pos(-1);
        Ok(())
    }

    fn finish(&self) -> Result<(), EncodeError> {
        if self.written == self.original.starts.len() {
            return Ok(());
        }
        Err(EncodeError::Adapter(format!(
            "{} pictures were encoded of the original's {}",
            self.written,
            self.original.starts.len()
        )))
    }
}

enum SoundTrack {
    Copied(CopiedSound),
    Decoded(Box<DecodedSound>),
}

impl SoundTrack {
    fn open(proxy: &ProxyMux<'_>, cancel: &CancelToken) -> Result<Option<Self>, CopyError> {
        let Some(sound) = proxy
            .original
            .sound
            .filter(|_| proxy.sound != ProxySound::Discard)
        else {
            return Ok(None);
        };
        if sound.copyable && proxy.sound == ProxySound::CopyOrEncode {
            return CopiedSound::open(proxy.source, sound.stream, cancel)
                .map(|copied| Some(Self::Copied(copied)));
        }
        let mut decoder = NativeAudioDecoder::open(proxy.source.clone(), sound.sample_rate)?;
        decoder.set_decode_policy(proxy.decode_policy);
        let speakers = decoder.speakers();
        let aac = AudioStreamConfig {
            codec: NativeAudioCodec::Aac,
            sample_rate: sound.sample_rate,
            speakers,
            bit_rate: AAC_BIT_RATE_PER_CHANNEL
                * u32::try_from(speakers.channels()).unwrap_or(u32::MAX),
        };
        let aac = open_audio_encoder(aac, true)
            .is_ok_and(|opened| opened.encoder_rate == sound.sample_rate)
            .then_some(aac);
        Ok(Some(Self::Decoded(Box::new(DecodedSound {
            decoder,
            sample_rate: sound.sample_rate,
            speakers,
            aac,
            next: 0,
            waiting: VecDeque::new(),
            ended: false,
        }))))
    }

    const fn codec(&self) -> &'static str {
        match self {
            Self::Decoded(sound) if sound.aac.is_none() => "pcm-s16",
            Self::Copied(_) | Self::Decoded(_) => "aac",
        }
    }

    fn stream(&self) -> Result<AudioStream, EncodeError> {
        match self {
            Self::Copied(sound) => {
                let stream = &sound.input.streams()[sound.stream];
                Ok(AudioStream::Copy {
                    parameters: stream.codecpar().clone(),
                    time_base: stream.time_base,
                })
            }
            Self::Decoded(sound) => match sound.aac {
                Some(aac) => Ok(AudioStream::Encode(aac)),
                None => Ok(AudioStream::Copy {
                    parameters: pcm_parameters(sound.sample_rate, &sound.speakers)?,
                    time_base: sample_base(sound.sample_rate)?,
                }),
            },
        }
    }

    fn write_until(
        &mut self,
        ticks: i64,
        muxer: &mut Muxer,
        stages: &mut EncodeStageTimings,
        cancel: &CancelToken,
    ) -> Result<(), CopyError> {
        match self {
            Self::Copied(sound) => sound.write_until(ticks, muxer, cancel),
            Self::Decoded(sound) => sound.write_until(ticks, muxer, stages, cancel),
        }
    }
}

struct CopiedSound {
    input: DemuxInput,
    stream: usize,
    time_base: AVRational,
    waiting: Option<AVPacket>,
}

impl CopiedSound {
    fn open(
        source: &SourceLocation,
        stream: usize,
        cancel: &CancelToken,
    ) -> Result<Self, CopyError> {
        let mut input = open_input(source)?;
        interrupt_on_cancel(&input, cancel);
        input.discard_all_but(stream);
        let time_base = input
            .streams()
            .get(stream)
            .ok_or(DecodeError::OutOfRange)?
            .time_base;
        Ok(Self {
            input,
            stream,
            time_base,
            waiting: None,
        })
    }

    fn write_until(
        &mut self,
        ticks: i64,
        muxer: &mut Muxer,
        cancel: &CancelToken,
    ) -> Result<(), CopyError> {
        loop {
            if self.waiting.is_none() {
                self.waiting = self
                    .input
                    .read_packet()
                    .map_err(|error| fatal_demux_failure(&self.input, error, cancel))?;
            }
            let Some(packet) = self.waiting.as_mut() else {
                return Ok(());
            };
            if cancel.is_cancelled() {
                return Err(CopyError::Cancelled);
            }
            if usize::try_from(packet.stream_index) != Ok(self.stream) {
                self.waiting = None;
                continue;
            }
            if av_rescale_q(packet.pts, self.time_base, tick_base()) > ticks {
                return Ok(());
            }
            packet.set_pos(-1);
            muxer.write_copied_audio(packet)?;
            self.waiting = None;
        }
    }
}

struct DecodedSound {
    decoder: NativeAudioDecoder,
    sample_rate: u32,
    speakers: SpeakerLayout,
    aac: Option<AudioStreamConfig>,
    next: i64,
    waiting: VecDeque<AudioBlock>,
    ended: bool,
}

impl DecodedSound {
    fn write_until(
        &mut self,
        ticks: i64,
        muxer: &mut Muxer,
        stages: &mut EncodeStageTimings,
        cancel: &CancelToken,
    ) -> Result<(), CopyError> {
        let target =
            i128::from(ticks) * i128::from(self.sample_rate) / i128::from(TICKS_PER_SECOND);
        while i128::from(self.next) < target {
            let Some(block) = self.next_block(cancel)? else {
                return Ok(());
            };
            beat_request();
            if self.aac.is_some() {
                muxer.write_audio(&block, stages)?;
            } else {
                muxer.write_copied_audio(&mut pcm_packet(&block)?)?;
            }
        }
        Ok(())
    }

    /// The next block from file time zero on, with silence where the original has no sound.
    fn next_block(&mut self, cancel: &CancelToken) -> Result<Option<AudioBlock>, CopyError> {
        while self.waiting.is_empty() && !self.ended {
            match self.decoder.decode_next(cancel)? {
                DecodeEvent::Audio(block) => self.queue(block),
                DecodeEvent::EndOfStream => self.ended = true,
                _ => {}
            }
        }
        let block = self.waiting.pop_front();
        if let Some(block) = &block {
            self.next = block.start_sample.saturating_add(length_of(block));
        }
        Ok(block)
    }

    fn queue(&mut self, mut block: AudioBlock) {
        let early = (self.next - block.start_sample).clamp(0, length_of(&block));
        if early == length_of(&block) {
            return;
        }
        for channel in &mut block.channels {
            channel.drain(..usize::try_from(early).unwrap_or(0));
        }
        block.start_sample += early;
        let mut at = self.next;
        while at < block.start_sample {
            let frames = (block.start_sample - at).min(SILENCE_BLOCK_FRAMES);
            self.waiting.push_back(AudioBlock {
                start_sample: at,
                sample_rate: block.sample_rate,
                speakers: block.speakers,
                channels: vec![
                    vec![0.0; usize::try_from(frames).unwrap_or(0)];
                    block.channels.len()
                ],
            });
            at += frames;
        }
        self.waiting.push_back(block);
    }
}

fn length_of(block: &AudioBlock) -> i64 {
    block
        .channels
        .first()
        .and_then(|channel| i64::try_from(channel.len()).ok())
        .unwrap_or(0)
}

fn sample_base(sample_rate: u32) -> Result<AVRational, EncodeError> {
    i32::try_from(sample_rate)
        .map(|rate| ra(1, rate))
        .map_err(|_| EncodeError::Adapter("audio sample rate is out of range".into()))
}

fn pcm_parameters(
    sample_rate: u32,
    speakers: &SpeakerLayout,
) -> Result<AVCodecParameters, EncodeError> {
    let codec = AVCodec::find_decoder(ffi::AV_CODEC_ID_PCM_S16LE)
        .ok_or_else(|| EncodeError::Adapter("this FFmpeg runtime has no 16-bit PCM".into()))?;
    let mut context = AVCodecContext::new(&codec);
    context.set_sample_rate(sample_base(sample_rate)?.den);
    context.set_sample_fmt(ffi::AV_SAMPLE_FMT_S16);
    context.set_ch_layout(
        ffmpeg_layout(speakers)
            .map_err(|error| EncodeError::Adapter(error.to_string()))?
            .into_inner(),
    );
    Ok(context.extract_codecpar())
}

fn pcm_packet(block: &AudioBlock) -> Result<AVPacket, EncodeError> {
    let planes = block.channels.iter().map(Vec::as_slice).collect::<Vec<_>>();
    let mut bytes = Vec::new();
    PcmSampleFormat::S16.interleave(
        &planes,
        &(0..planes.len()).collect::<Vec<_>>(),
        planes.first().map_or(0, |plane| plane.len()),
        &mut bytes,
    );
    let mut packet =
        alpha2_ffmpeg_bridge::packet_from_bytes(&bytes).map_err(encode_adapter_error)?;
    packet.set_pts(block.start_sample);
    packet.set_dts(block.start_sample);
    packet.set_duration(length_of(block));
    packet.set_flags(ffi::AV_PKT_FLAG_KEY.cast_signed());
    Ok(packet)
}
