//! What a proxy takes from its original besides the picture: each picture's time, and the sound.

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
use crate::convert::{encode_adapter_error, tick_base, timestamp};
use crate::decode::{
    FirstTimes, ProbeResult, decoder_allowed, fatal_demux_failure, ffmpeg_layout,
    interrupt_on_cancel, metadata_text, open_input,
};
use crate::encode::EncodeStageTimings;
use crate::mux::{AudioStream, AudioTrack, Muxer, TrackTags, VideoStream};
use crate::partial::{PartialOutput, PublishReport};
use crate::passthrough::CopyError;
use crate::sound_scan::{SoundScan, is_outside_edits};
use crate::{DecodePolicy, FileFacts, NativeAudioDecoder};

const AAC_BIT_RATE_PER_CHANNEL: u32 = 64_000;
const SOUND_LEAD: i64 = TICKS_PER_SECOND / 10;
const SILENCE_BLOCK_FRAMES: i64 = 4_096;

/// The picture times of a proxy's original, and its audio streams.
#[derive(Clone, Debug)]
pub struct ProxyOriginal {
    starts: Vec<MediaTime>,
    end: MediaTime,
    sounds: Vec<OriginalSound>,
}

#[derive(Clone, Debug)]
struct OriginalSound {
    stream: usize,
    ordinal: u32,
    sample_rate: u32,
    copyable: bool,
    selected: bool,
    tags: TrackTags,
}

impl ProxyOriginal {
    /// Reads every packet of the video stream `source` plays by default and of its audio streams,
    /// or of the default one alone when the host cannot decode them all.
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
        let mut input = open_input(source)?;
        interrupt_on_cancel(&input, cancel);
        let mut sounds = original_sounds(&input, &facts.probe);
        input.keep_only(
            &std::iter::once(video)
                .chain(sounds.iter().map(|sound| sound.stream))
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
        let mut scans = sounds
            .iter()
            .map(|sound| (sound.stream, SoundScan::default()))
            .collect::<Vec<_>>();
        while let Some(packet) = input
            .read_packet()
            .map_err(|error| fatal_demux_failure(&input, error, cancel))?
        {
            beat_request();
            let stream = usize::try_from(packet.stream_index).ok();
            if stream == Some(video) {
                pictures.push(&packet);
            } else if let Some((_, scan)) =
                scans.iter_mut().find(|(sound, _)| Some(*sound) == stream)
            {
                scan.push(&packet);
            }
        }
        for (sound, (_, scan)) in sounds.iter_mut().zip(&scans) {
            sound.copyable &= in_mp4 && scan.refusal().is_none();
        }
        let (starts, last_end) = pictures
            .finish(time_base)
            .or_else(|| evenly_timed(facts))
            .ok_or_else(no_picture)?;
        let end = facts
            .video_end
            .filter(|end| starts.last() < Some(end))
            .unwrap_or(last_end);
        Ok(Self {
            starts,
            end,
            sounds,
        })
    }

    /// When each picture is shown, in order.
    #[must_use]
    pub fn picture_times(&self) -> &[MediaTime] {
        &self.starts
    }

    /// The mean rate of the pictures, for an encoder that takes one rate.
    #[must_use]
    pub fn mean_rate(&self) -> FrameRate {
        let seconds = |from: MediaTime, to: MediaTime| {
            #[expect(
                clippy::cast_precision_loss,
                reason = "a file's length in ticks is far below 2^52"
            )]
            let ticks = (to.ticks() - from.ticks()) as f64;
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
        (next.ticks() - self.starts[picture].ticks()).max(1)
    }

    /// `index` counts decode times in pictures, the first ones before picture zero.
    fn decode_time(&self, index: i64) -> Option<i64> {
        match usize::try_from(index) {
            Ok(index) => self.starts.get(index).map(|start| start.ticks()),
            Err(_) => self
                .starts
                .first()?
                .ticks()
                .checked_add(index.checked_mul(self.picture_length(0))?),
        }
    }
}

pub(crate) fn plays_by_default(stream: &rsmpeg::avformat::AVStreamRef<'_>) -> bool {
    i64::from(stream.disposition) & i64::from(ffi::AV_DISPOSITION_DEFAULT) != 0
}

fn original_sounds(input: &DemuxInput, probe: &ProbeResult) -> Vec<OriginalSound> {
    let mut sounds = Vec::new();
    let mut every = true;
    for (stream, ordinal) in probe.audio_streams().zip(0_u32..) {
        let Some(sample_rate) = stream
            .sample_rate
            .filter(|_| decoder_allowed(input, stream.index))
        else {
            every = false;
            continue;
        };
        sounds.push(OriginalSound {
            stream: stream.index,
            ordinal,
            sample_rate,
            copyable: stream.codec == "aac",
            selected: probe.selected_audio == Some(stream.index),
            tags: TrackTags {
                // FFmpeg reads the title of an MP4 track as `name`.
                title: stream
                    .title
                    .clone()
                    .or_else(|| metadata_text(input.streams()[stream.index].metadata(), c"name")),
                language: stream.language.clone(),
                default: plays_by_default(&input.streams()[stream.index]),
            },
        });
    }
    if !every {
        sounds.retain(|sound| sound.selected);
    }
    sounds
}

fn one_per_second() -> FrameRate {
    FrameRate::new(1, 1).expect("1/1 is a frame rate")
}

fn evenly_timed(facts: &FileFacts) -> Option<(Vec<MediaTime>, MediaTime)> {
    let rate = facts.frame_rate?;
    let end = facts.video_end.or(facts.end)?;
    let starts = (0..)
        .map_while(|frame| rate.frame_start(frame))
        .take_while(|time| *time < end)
        .collect::<Vec<_>>();
    (!starts.is_empty()).then_some((starts, end))
}

#[derive(Default)]
struct PictureScan {
    first: FirstTimes,
    starts: Vec<i64>,
    end: i64,
    before_zero: bool,
    untimed: bool,
}

impl PictureScan {
    fn push(&mut self, packet: &AVPacket) {
        self.first.push(packet);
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

    fn finish(mut self, time_base: AVRational) -> Option<(Vec<MediaTime>, MediaTime)> {
        if self.untimed {
            return None;
        }
        if self.before_zero && self.end > 0 {
            self.starts.push(0);
        }
        let clock = self.first.clock(time_base);
        let shown = |stored| Some(clock.place(timestamp(stored, time_base)?));
        let mut starts = self
            .starts
            .into_iter()
            .map(shown)
            .collect::<Option<Vec<_>>>()?;
        starts.sort_unstable();
        starts.dedup();
        (!starts.is_empty()).then_some((starts, shown(self.end)?))
    }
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

/// An audio stream [`mux_proxy`] wrote.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProxyAudioStream {
    /// `aac` or `pcm-s16`.
    pub codec: &'static str,
    /// Whether it is the original's packets.
    pub copied: bool,
}

/// What [`mux_proxy`] wrote.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProxyMuxReport {
    /// The audio streams in the order of the original's; the default one alone where the host
    /// cannot decode them all.
    pub audio: Vec<ProxyAudioStream>,
    /// How the finished file was published.
    pub publish: Option<PublishReport>,
}

/// Writes the MP4 proxy into `output` and publishes it: the encoded pictures at the original's
/// times, with its audio streams.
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
    let (mut sounds, tracks) = open_sounds(proxy, cancel)?;
    let mut muxer = Muxer::open_claimed(
        output,
        Container::Mp4,
        VideoStream {
            parameters,
            time_base: tick_base(),
            copied: true,
            frame_rate: None,
        },
        tracks,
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
        for (track, sound) in sounds.iter_mut().enumerate() {
            sound.write_until(
                packet.dts.saturating_add(SOUND_LEAD),
                (&mut muxer, track),
                &mut stages,
                cancel,
            )?;
        }
        muxer.write_video(&mut packet, tick_base(), &mut stages)?;
    }
    timing.finish()?;
    for (track, sound) in sounds.iter_mut().enumerate() {
        sound.write_until(i64::MAX, (&mut muxer, track), &mut stages, cancel)?;
    }
    muxer.finish_audio()?;
    muxer.write_ready_audio(true, &mut stages)?;
    muxer.close(cancel)?;
    Ok(ProxyMuxReport {
        audio: sounds.iter().map(SoundTrack::written).collect(),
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
        let shown = self.original.starts[picture].ticks();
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
            let length = self.original.end.ticks() - self.original.starts[0].ticks();
            (length - (decoded - first)).max(1)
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

fn open_sounds(
    proxy: &ProxyMux<'_>,
    cancel: &CancelToken,
) -> Result<(Vec<SoundTrack>, Vec<AudioTrack>), CopyError> {
    if proxy.sound == ProxySound::Discard {
        return Ok((Vec::new(), Vec::new()));
    }
    let sounds = &proxy.original.sounds;
    let named = sounds.len() > 1;
    let open = |sound: &OriginalSound| {
        let opened = SoundTrack::open(proxy, sound, cancel)?;
        let track = AudioTrack {
            stream: opened.stream()?,
            tags: named.then(|| sound.tags.clone()),
        };
        Ok((opened, track))
    };
    sounds
        .iter()
        .map(open)
        .collect::<Result<_, _>>()
        .or_else(|error| {
            if !named {
                return Err(error);
            }
            sounds
                .iter()
                .filter(|sound| sound.selected)
                .map(open)
                .collect()
        })
}

enum SoundTrack {
    Copied(CopiedSound),
    Decoded(Box<DecodedSound>),
}

impl SoundTrack {
    fn open(
        proxy: &ProxyMux<'_>,
        sound: &OriginalSound,
        cancel: &CancelToken,
    ) -> Result<Self, CopyError> {
        if sound.copyable && proxy.sound == ProxySound::CopyOrEncode {
            return CopiedSound::open(proxy.source, sound.stream, cancel).map(Self::Copied);
        }
        let mut decoder = NativeAudioDecoder::open_stream(
            proxy.source.clone(),
            sound.sample_rate,
            Some(sound.ordinal),
        )?;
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
        Ok(Self::Decoded(Box::new(DecodedSound {
            decoder,
            sample_rate: sound.sample_rate,
            speakers,
            aac,
            filled: GaplessSound::default(),
            ended: false,
        })))
    }

    const fn written(&self) -> ProxyAudioStream {
        ProxyAudioStream {
            codec: match self {
                Self::Decoded(sound) if sound.aac.is_none() => "pcm-s16",
                Self::Copied(_) | Self::Decoded(_) => "aac",
            },
            copied: matches!(self, Self::Copied(_)),
        }
    }

    fn stream(&self) -> Result<AudioStream, EncodeError> {
        match self {
            Self::Copied(sound) => {
                let stream = &sound.input.streams()[sound.stream];
                Ok(AudioStream::Copy {
                    parameters: stream.codecpar().clone(),
                    time_base: stream.time_base,
                    codec_delay: MediaTime::ZERO,
                })
            }
            Self::Decoded(sound) => match sound.aac {
                Some(aac) => Ok(AudioStream::Encode(aac)),
                None => Ok(AudioStream::Copy {
                    parameters: pcm_parameters(sound.sample_rate, &sound.speakers)?,
                    time_base: sample_base(sound.sample_rate)?,
                    codec_delay: MediaTime::ZERO,
                }),
            },
        }
    }

    fn write_until(
        &mut self,
        ticks: i64,
        output: (&mut Muxer, usize),
        stages: &mut EncodeStageTimings,
        cancel: &CancelToken,
    ) -> Result<(), CopyError> {
        match self {
            Self::Copied(sound) => sound.write_until(ticks, output, cancel),
            Self::Decoded(sound) => sound.write_until(ticks, output, stages, cancel),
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
        (muxer, track): (&mut Muxer, usize),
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
            muxer.write_copied_audio(track, packet)?;
            self.waiting = None;
        }
    }
}

struct DecodedSound {
    decoder: NativeAudioDecoder,
    sample_rate: u32,
    speakers: SpeakerLayout,
    aac: Option<AudioStreamConfig>,
    filled: GaplessSound,
    ended: bool,
}

#[derive(Default)]
struct GaplessSound {
    next: i64,
    waiting: Option<AudioBlock>,
}

impl DecodedSound {
    fn write_until(
        &mut self,
        ticks: i64,
        (muxer, track): (&mut Muxer, usize),
        stages: &mut EncodeStageTimings,
        cancel: &CancelToken,
    ) -> Result<(), CopyError> {
        let target =
            i128::from(ticks) * i128::from(self.sample_rate) / i128::from(TICKS_PER_SECOND);
        while i128::from(self.filled.next) < target {
            if cancel.is_cancelled() {
                return Err(CopyError::Cancelled);
            }
            let Some(block) = self.next_block(cancel)? else {
                return Ok(());
            };
            beat_request();
            if self.aac.is_some() {
                muxer.write_audio(track, &block, stages)?;
            } else {
                muxer.write_copied_audio(track, &mut pcm_packet(&block)?)?;
            }
        }
        Ok(())
    }

    fn next_block(&mut self, cancel: &CancelToken) -> Result<Option<AudioBlock>, CopyError> {
        while self.filled.waiting.is_none() && !self.ended {
            let event = match self.decoder.decode_next(cancel) {
                Err(_) if self.decoder.cut_end().is_some() => DecodeEvent::EndOfStream,
                event => event?,
            };
            match event {
                DecodeEvent::Audio(block) => self.filled.push(block),
                DecodeEvent::EndOfStream => self.ended = true,
                _ => {}
            }
        }
        Ok(self.filled.pop())
    }
}

impl GaplessSound {
    fn push(&mut self, mut block: AudioBlock) {
        let early = (self.next - block.start_sample).clamp(0, length_of(&block));
        if early == length_of(&block) {
            return;
        }
        for channel in &mut block.channels {
            channel.drain(..usize::try_from(early).unwrap_or(0));
        }
        block.start_sample += early;
        self.waiting = Some(block);
    }

    fn pop(&mut self) -> Option<AudioBlock> {
        let silent = self.waiting.as_ref()?.start_sample - self.next;
        let block = if silent > 0 {
            self.silence(silent.min(SILENCE_BLOCK_FRAMES))?
        } else {
            self.waiting.take()?
        };
        self.next = block.start_sample.saturating_add(length_of(&block));
        Some(block)
    }

    fn silence(&self, frames: i64) -> Option<AudioBlock> {
        let sound = self.waiting.as_ref()?;
        let channel = vec![0.0; usize::try_from(frames).ok()?];
        Some(AudioBlock {
            start_sample: self.next,
            sample_rate: sound.sample_rate,
            speakers: sound.speakers,
            channels: vec![channel; sound.channels.len()],
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sound(start_sample: i64, frames: usize) -> AudioBlock {
        let speakers = SpeakerLayout::default_for(1).expect("mono");
        AudioBlock {
            start_sample,
            sample_rate: 48_000,
            speakers,
            channels: vec![vec![0.5; frames]],
        }
    }

    #[test]
    fn a_gap_of_years_is_filled_one_block_at_a_time() {
        let mut filled = GaplessSound::default();
        filled.push(sound(1 << 44, 10));
        for block in 0..3 {
            let silence = filled.pop().expect("silence");
            assert_eq!(silence.start_sample, block * SILENCE_BLOCK_FRAMES);
            assert_eq!(length_of(&silence), SILENCE_BLOCK_FRAMES);
        }
    }

    #[test]
    fn silence_ends_where_the_sound_starts_and_repeated_sound_is_dropped() {
        let mut filled = GaplessSound::default();
        let mut given = Vec::new();
        for block in [sound(5_000, 100), sound(5_050, 100), sound(5_060, 20)] {
            filled.push(block);
            while let Some(block) = filled.pop() {
                given.push((block.start_sample, length_of(&block), block.channels[0][0]));
            }
        }
        assert_eq!(
            given,
            [
                (0, 4_096, 0.0),
                (4_096, 904, 0.0),
                (5_000, 100, 0.5),
                (5_100, 50, 0.5),
            ]
        );
    }
}
