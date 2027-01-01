//! Container probing and the native audio/video decoders.

use alpha2_host_media::remote::SourceLocation;
use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::io::{Read, Seek};
use std::time::{Duration, Instant};

use crate::alpha::{AlphaCompanion, RawFrame};
use crate::continuity::{Continuity, Judged};
use crate::expected_pictures::{ExpectedPictures, Missing};
use crate::recovery::{
    DecodeDiagnostics, DecodePolicy, FfmpegRecovery, Recovery, WorkBudget,
    audio_timestamp_in_range, submit_packet,
};
use crate::sound_parts::{JoinedSound, probe_with_joined_sound};
use alpha2_host_media::audio_timeline::{SourceTimeline, continues};
use alpha2_host_media::stills::probe_still_file;
use alpha2_host_media::watched::Watched;
use alpha2_media::stills::{StillInfo, still_format};

use crate::convert::{
    adapter_error, check_frame_size, codec_thread_budget, color_metadata, convert_video_frame,
    declared_sar, frame_color_metadata, guess_sar, orientation_from_display, shown_timestamp,
    stream_rotation, tick_base, timestamp,
};
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
use crate::open_recipe::HardwareRecipe;
use crate::open_recipe::{OpenRecipe, refused_entry};
use crate::picture_times::{PictureTimes, stores_decode_order};
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
use crate::video_frame::HardwareDecoderSpec;
use crate::video_frame::{HardwareDecodeFallback, HardwareOpenError};
use alpha2_audio::{Drift, PlacedSound, Stretches, TimedSound, shifted};
use alpha2_container::{AudioCodec, AudioPlaces, CountedTrack, FourCc, PcmFormat};
use alpha2_ffmpeg_bridge::{
    CustomInput, DecodedFrame, DemuxInput, InputLocation, InputReader, OpenInputError,
    codec_parameters_extradata, packet_bytes,
};
use alpha2_media::{
    AudioBlock, CancelToken, ColorMetadata, ContainerCrop, DecodeError, DecodeEvent, DecodeRequest,
    DecodeResult, DecodedVideoFrame, Decoder, MAX_AUDIO_CHANNELS, Orientation, SampleAspectRatio,
    SourceAlpha, Speaker, SpeakerLayout, StreamAlpha, StreamInfo, StreamKind,
};
use alpha2_time::{FrameRate, MediaTime, PictureClock, TICKS_PER_SECOND};
use rsmpeg::avcodec::{AVCodec, AVCodecContext, AVCodecParameters, AVCodecRef, AVPacket};
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
use rsmpeg::avutil::AVHWDeviceContext;
use rsmpeg::avutil::{AVChannelLayout, AVFrame, AVRational, av_rescale_q, av_rescale_q_rnd, ra};
use rsmpeg::error::RsmpegError;
use rsmpeg::ffi;
use rsmpeg::swresample::SwrContext;

/// Container-level probe and deterministic stream selection.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeResult {
    /// Demuxer name.
    pub format: String,
    /// The duration the container states, from its first presentation on. A stated length can be
    /// wrong; [`file_facts`](crate::file_facts) measures where a file ends.
    pub duration: Option<MediaTime>,
    /// The container's first presentation on the media's own timeline: zero for most files, later
    /// for a transport stream or a delayed start.
    pub start: Option<MediaTime>,
    /// Every audio/video stream in demuxer order, other streams left out; look one up by
    /// [`StreamInfo::index`], not by position.
    pub streams: Vec<StreamInfo>,
    /// The `AVStream` index of the video stream a reader shows (never an attached picture), `None`
    /// when no video stream decodes.
    pub selected_video: Option<usize>,
    /// The `AVStream` index of the audio stream a reader plays, `None` when none decodes.
    pub selected_audio: Option<usize>,
}

impl ProbeResult {
    /// The entry of `streams` with `AVStream` index `index`.
    #[must_use]
    pub fn stream(&self, index: usize) -> Option<&StreamInfo> {
        self.streams.iter().find(|stream| stream.index == index)
    }

    /// The selected video stream's entry.
    #[must_use]
    pub fn selected_video_stream(&self) -> Option<&StreamInfo> {
        self.selected_video.and_then(|index| self.stream(index))
    }

    /// The selected audio stream's entry.
    #[must_use]
    pub fn selected_audio_stream(&self) -> Option<&StreamInfo> {
        self.selected_audio.and_then(|index| self.stream(index))
    }

    /// The audio streams, in demuxer order; a clip's `audio.stream` counts over these.
    pub fn audio_streams(&self) -> impl Iterator<Item = &StreamInfo> {
        self.streams
            .iter()
            .filter(|stream| stream.kind == StreamKind::Audio)
    }

    /// The audio stream a clip's `audio.stream` of `ordinal` names.
    #[must_use]
    pub fn audio_stream(&self, ordinal: u32) -> Option<&StreamInfo> {
        self.audio_streams().nth(usize::try_from(ordinal).ok()?)
    }

    /// The selected audio stream's position among [`Self::audio_streams`].
    #[must_use]
    pub fn selected_audio_ordinal(&self) -> Option<u32> {
        let selected = self.selected_audio?;
        let position = self
            .audio_streams()
            .position(|stream| stream.index == selected)?;
        u32::try_from(position).ok()
    }
}

/// Opens a local resource using the system `FFmpeg` 8 shared libraries.
///
/// # Errors
/// Returns a platform-neutral adapter error for invalid paths or demux failures.
pub fn probe(source: impl Into<SourceLocation>) -> Result<ProbeResult, DecodeError> {
    let source = source.into();
    let input = open_input(&source)?;
    probe_with_joined_sound(&input, &source).map(|(probe, _)| probe)
}

/// Software video decoder with exact timestamp conversion and drain semantics.
pub struct NativeDecoder {
    continuity: Continuity,
    pub(crate) input: DemuxInput,
    pub(crate) streams: Vec<StreamInfo>,
    pub(crate) video_index: usize,
    pub(crate) time_base: AVRational,
    pub(crate) decoder: AVCodecContext,
    pub(crate) recipe: OpenRecipe,
    /// `FFmpeg`'s MP4 demuxer announces a record only with a packet whose sample description is not
    /// the previous packet's.
    next_record: Option<Vec<u8>>,
    next_packet_refusal: Option<HardwareOpenError>,
    draining: bool,
    pub(crate) entry_refusal: Option<HardwareDecodeFallback>,
    pub(crate) orientation: Orientation,
    /// The probed pixel aspect ratio: the container's declaration, else the codec parameters'.
    pub(crate) sample_aspect_ratio: SampleAspectRatio,
    pub(crate) container_crop: ContainerCrop,
    /// The color the stream's tags describe, as probed.
    pub(crate) color: Option<ColorMetadata>,
    /// The project's declared color, which overrides every tag ([`Self::declare_color`]).
    pub(crate) declared_color: Option<ColorMetadata>,
    pub(crate) video_scaler: crate::convert::FrameScaler,
    pub(crate) pending: VecDeque<RawFrame>,
    pub(crate) demux_eof: bool,
    pub(crate) decoder_flushed: bool,
    pub(crate) stages: DecodeStageTimings,
    /// When the stream's first frame is presented, once a seek from its first packet decoded it.
    first_video_pts: Option<MediaTime>,
    last_returned: Option<MediaTime>,
    resume_after: Option<MediaTime>,
    pub(crate) recovery: Recovery,
    clock: PictureClock,
    times: PictureTimes,
    expected: ExpectedPictures,
    /// Packets read ahead for [`Self::clock`], consumed before the demuxer until a seek drops them.
    prefetched: Prefetched,
    /// What this decoder does not decode of its stream (an alpha channel, extra layers).
    dropped_layer: Option<DroppedLayer>,
    alpha: Option<AlphaCompanion>,
}

/// Something a decoder leaves out of its stream (the frames still decode), for reports.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DroppedLayer {
    /// `alpha-dropped` or `extra-layers-dropped`.
    pub code: &'static str,
    /// Human-readable explanation.
    pub reason: String,
}

#[cfg(test)]
thread_local! {
    /// How long the next video packet read on this thread takes, slept or added to the virtual
    /// clock (`recovery::VIRTUAL_CLOCK`) when set.
    pub(crate) static READ_DELAY: std::cell::Cell<std::time::Duration> =
        const { std::cell::Cell::new(std::time::Duration::ZERO) };
}

/// Takes [`READ_DELAY`] once.
#[cfg(test)]
fn take_read_delay() {
    let delay = READ_DELAY.with(|cell| cell.replace(std::time::Duration::ZERO));
    if delay.is_zero() {
        return;
    }
    match crate::recovery::VIRTUAL_CLOCK.with(std::cell::Cell::get) {
        Some(now) => {
            crate::recovery::VIRTUAL_CLOCK.with(|clock| clock.set(Some(now.saturating_add(delay))));
        }
        None => std::thread::sleep(delay),
    }
}

/// Packets read ahead from the demuxer, consumed before it until a seek drops them.
pub(crate) type Prefetched = VecDeque<Result<Option<AVPacket>, RsmpegError>>;

/// The times of a stream's first packets, up to [`alpha2_time::ROUNDING_SCAN_FRAMES`] or
/// [`alpha2_time::ROUNDING_SCAN_BYTES`]: presentation timestamps, or the decode timestamps of a
/// stream that stores no others.
#[derive(Default)]
pub(crate) struct FirstTimes {
    times: Vec<i64>,
    packets: usize,
    bytes: u64,
    in_decode_order: bool,
}

impl FirstTimes {
    const fn is_complete(&self) -> bool {
        self.packets >= alpha2_time::ROUNDING_SCAN_FRAMES
            || self.bytes >= alpha2_time::ROUNDING_SCAN_BYTES
    }

    pub(crate) fn push(&mut self, packet: &AVPacket) {
        if self.is_complete() {
            return;
        }
        self.in_decode_order |= self.packets == 0 && stores_decode_order(Some(packet));
        self.packets += 1;
        self.bytes = self
            .bytes
            .saturating_add(u64::try_from(packet.size).unwrap_or(0));
        let time = if self.in_decode_order {
            packet.dts
        } else {
            packet.pts
        };
        self.times.extend(crate::recovery::pts(time));
    }

    pub(crate) fn clock(&self, time_base: AVRational) -> PictureClock {
        PictureClock::of(&self.times, time_base.num.into(), time_base.den.into())
    }
}

/// Reads the packets of stream `index` whose times [`FirstTimes`] takes.
///
/// The decode replays these packets first, so the input never seeks back and a read failure
/// surfaces where the decode meets it.
fn read_first_packets(input: &mut DemuxInput, index: usize) -> (Prefetched, FirstTimes) {
    let mut read = VecDeque::new();
    let mut first = FirstTimes::default();
    while !first.is_complete() {
        let packet = input.read_packet();
        let more = match &packet {
            Ok(Some(packet)) => {
                if usize::try_from(packet.stream_index).ok() == Some(index) {
                    first.push(packet);
                }
                true
            }
            Ok(None) | Err(_) => false,
        };
        read.push_back(packet);
        if !more {
            break;
        }
    }
    (read, first)
}

fn read_first_sound(input: &mut DemuxInput, index: usize, places: &mut AudioPlaces) -> Prefetched {
    let mut read = VecDeque::new();
    while places.scans() && read_sound_packet(input, index, places, &mut read) {}
    places.open();
    read
}

fn read_sound_packet(
    input: &mut DemuxInput,
    index: usize,
    places: &mut AudioPlaces,
    read: &mut Prefetched,
) -> bool {
    let packet = input.read_packet();
    let goes_on = match &packet {
        Ok(Some(packet)) if usize::try_from(packet.stream_index).ok() == Some(index) => {
            let time = crate::recovery::pts(packet.pts);
            if let Some(time) = time {
                places.push(time, packet_bytes(packet));
            }
            time.is_some()
        }
        Ok(Some(_)) => true,
        Ok(None) | Err(_) => false,
    };
    read.push_back(packet);
    goes_on
}

fn sound_places(
    input: &DemuxInput,
    index: usize,
    channels: usize,
) -> Result<(u32, AudioPlaces), DecodeError> {
    let stream = input.streams().get(index).ok_or(DecodeError::OutOfRange)?;
    let parameters = stream.codecpar();
    let sample_rate = u32::try_from(parameters.sample_rate).unwrap_or(0);
    let places = AudioPlaces::new(CountedTrack {
        codec: audio_codec(parameters.codec_id),
        config: &codec_parameters_extradata(&parameters),
        sample_rate,
        channels: u32::try_from(channels).unwrap_or(0),
        time_base: (stream.time_base.num.into(), stream.time_base.den.into()),
    });
    Ok((sample_rate, places))
}

fn first_packet(prefetched: &Prefetched, index: usize) -> Option<&AVPacket> {
    prefetched
        .iter()
        .filter_map(|packet| packet.as_ref().ok()?.as_ref())
        .find(|packet| usize::try_from(packet.stream_index).ok() == Some(index))
}

pub(crate) fn read_picture_clock(
    input: &mut DemuxInput,
    video_index: usize,
    time_base: AVRational,
) -> (Prefetched, PictureClock) {
    let (read, first) = read_first_packets(input, video_index);
    (read, first.clock(time_base))
}

/// Where one video decode session's wall time went, split so hardware decode is told
/// apart from mere submission.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeStageTimings {
    /// `av_read_frame`: container demux and file I/O.
    pub demux: Duration,
    /// `avcodec_send_packet`: handing a packet to the codec.
    pub send_packet: Duration,
    /// `avcodec_receive_frame`: producing one picture. A hardware session waits here for `FFmpeg`'s
    /// synchronization, so this separates decode from submission.
    pub receive_frame: Duration,
    /// Turning the picture into a host frame: pixel conversion (software) or
    /// surface metadata (hardware).
    pub convert: Duration,
    /// `av_seek_frame` and the codec flush that follows it.
    pub seek: Duration,
    /// How many times the input was sought.
    pub seeks: u64,
    /// How many pictures were turned into host frames.
    pub conversions: u64,
}

impl DecodeStageTimings {
    /// Adds another session's spans to these, saturating on overflow.
    #[must_use]
    pub fn merged(self, other: Self) -> Self {
        Self {
            demux: self.demux.saturating_add(other.demux),
            send_packet: self.send_packet.saturating_add(other.send_packet),
            receive_frame: self.receive_frame.saturating_add(other.receive_frame),
            convert: self.convert.saturating_add(other.convert),
            seek: self.seek.saturating_add(other.seek),
            seeks: self.seeks.saturating_add(other.seeks),
            conversions: self.conversions.saturating_add(other.conversions),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputPosition {
    /// Opened, with no read or seek since.
    Opened,
    Moved,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AudioContinuity {
    Continuous,
    Damaged,
}

/// Streaming `FFmpeg` audio decoder normalized to project-rate planar `f32`.
///
/// Blocks keep the stream's channel order ([`Self::speakers`]). `swresample` converts
/// each frame to `f32` at its own rate, rematrixing only a frame whose layout differs from the
/// stream's; the source timeline places it by timestamp and `alpha2_audio::Resampler` (shared with
/// the browser host) brings it to the project rate.
pub(crate) struct FfmpegAudioDecoder {
    pub(crate) source: SourceLocation,
    continuity: Continuity,
    pub(crate) input: DemuxInput,
    input_position: InputPosition,
    pub(crate) streams: Vec<StreamInfo>,
    pub(crate) audio_index: usize,
    pub(crate) time_base: AVRational,
    pub(crate) decoder: AVCodecContext,
    /// Converts sample format, and the layout of a frame unlike the stream's; never the rate.
    converter: Option<SwrContext>,
    pub(crate) sample_rate: u32,
    pub(crate) channel_count: usize,
    /// The speakers the stream declares, or its count's default.
    speakers: SpeakerLayout,
    /// Whether the stream declared no speaker and `speakers` is assumed.
    speakers_assumed: bool,
    /// `speakers` as `FFmpeg`'s layout: what every frame is converted to.
    output_layout: AVChannelLayout,
    /// The decoded source, placed and not yet resampled.
    timeline: SourceTimeline,
    pub(crate) pending: Vec<VecDeque<f32>>,
    /// Source-timeline index, at the output rate, of the first pending sample; `None` until a
    /// frame's timestamp places it.
    pub(crate) next_sample: Option<i64>,
    last_end: Option<i64>,
    pub(crate) block_frames: usize,
    pub(crate) demux_eof: bool,
    pub(crate) decoder_flushed: bool,
    recovery: Recovery,
    repair_audio: AudioContinuity,
    /// How a demuxer's made-up timestamps (raw ADTS) compare with the audio; `None` when
    /// the container has real ones.
    made_up: Option<MadeUpTimestamps>,
    places: Option<(u32, AudioPlaces)>,
    stretches: Option<Stretches>,
    drift: Drift,
    prefetched: Prefetched,
    /// Frames placed since open; placing one counts as progress before the target is reached.
    frames_placed: u64,
    /// The codec's seek pre-roll, in ticks.
    seek_preroll: i64,
    stated_end: Option<MediaTime>,
}

pub(crate) struct ProbedSound {
    pub(crate) source: SourceLocation,
    input: DemuxInput,
    pub(crate) probe: ProbeResult,
    index: usize,
    channels: usize,
    pub(crate) joined: Option<JoinedSound>,
}

impl ProbedSound {
    pub(crate) fn open(source: SourceLocation, stream: Option<u32>) -> Result<Self, DecodeError> {
        let input = open_input(&source)?;
        let (probe, joined) = probe_with_joined_sound(&input, &source)?;
        let index = audio_stream_index(&probe, stream)?;
        let info = probe
            .stream(index)
            .ok_or_else(|| DecodeError::Adapter("selected audio stream disappeared".into()))?;
        check_source_sample_rate(i64::from(info.sample_rate.unwrap_or(0)))?;
        let channels =
            usize::try_from(info.channels.unwrap_or(0)).map_err(|_| DecodeError::OutOfRange)?;
        if channels == 0 {
            return Err(DecodeError::Unsupported(
                "audio stream declares no channels".into(),
            ));
        }
        check_audio_channels(channels)?;
        let joined = joined.into_iter().find(|sound| sound.stream == index);
        Ok(Self {
            source,
            input,
            probe,
            index,
            channels,
            joined,
        })
    }

    pub(crate) fn is_read_by_the_container_reader(&self) -> bool {
        match self.input.iformat().name().to_bytes() {
            b"flac" => true,
            b"ogg" => self.probe.audio_streams().count() == 1,
            _ => self.joined.is_some(),
        }
    }

    pub(crate) fn speakers(
        &self,
        decoder: Option<&AVCodecContext>,
    ) -> Result<(SpeakerLayout, bool), DecodeError> {
        let stream = self
            .input
            .streams()
            .get(self.index)
            .ok_or(DecodeError::OutOfRange)?;
        let parameters = stream.codecpar();
        let declared = decoder
            .map(AVCodecContext::ch_layout)
            .into_iter()
            .chain([parameters.ch_layout()])
            .find(|layout| {
                layout.order != ffi::AV_CHANNEL_ORDER_UNSPEC
                    && usize::try_from(layout.nb_channels).ok() == Some(self.channels)
            })
            .map_or_else(
                || vec![Speaker::Unnamed; self.channels],
                |layout| layout_speakers(&layout),
            );
        SpeakerLayout::declared_or_default(&declared)
            .ok_or_else(|| unsupported_channels(self.channels))
    }

    pub(crate) fn stated_end(&self) -> Option<MediaTime> {
        if self.input.duration_estimation_method == ffi::AVFMT_DURATION_FROM_BITRATE {
            return None;
        }
        let time_base = self.input.streams().get(self.index)?.time_base;
        let start = av_rescale_q(
            stream_start(&self.input, self.index),
            time_base,
            tick_base(),
        );
        let duration = self.probe.stream(self.index)?.duration?;
        Some(MediaTime::from_ticks(
            start.saturating_add(duration.ticks()),
        ))
    }
}

fn stream_start(input: &DemuxInput, index: usize) -> i64 {
    input
        .streams()
        .get(index)
        .map(|stream| stream.start_time)
        .filter(|start| *start != ffi::AV_NOPTS_VALUE)
        .unwrap_or(0)
}

/// The `AVStream` index of audio stream `stream` ([`ProbeResult::audio_stream`]), or of the
/// selected one for `None`.
fn audio_stream_index(probe: &ProbeResult, stream: Option<u32>) -> Result<usize, DecodeError> {
    match stream {
        None => probe.selected_audio.ok_or_else(|| {
            DecodeError::Unsupported("source has no audio stream this runtime decodes".into())
        }),
        Some(ordinal) => probe
            .audio_stream(ordinal)
            .map(|info| info.index)
            .ok_or_else(|| {
                DecodeError::Unsupported(format!(
                    "source has no audio stream {ordinal}; it has {}",
                    probe.audio_streams().count()
                ))
            }),
    }
}

/// Timestamps a demuxer made up by counting each packet's samples at one rate.
struct MadeUpTimestamps {
    /// The stream's first rate, which every packet is counted at.
    rate: u32,
    /// How far the timestamps have run ahead of the decoded frames since the last restart,
    /// in the stream's time base.
    drift: i64,
    /// Whether a frame came at another rate, after which the timestamps no longer match the audio.
    rate_changed: bool,
}

fn audio_codec(id: ffi::AVCodecID) -> AudioCodec {
    match id {
        ffi::AV_CODEC_ID_AAC | ffi::AV_CODEC_ID_AAC_LATM => AudioCodec::Aac,
        ffi::AV_CODEC_ID_MP3 => AudioCodec::Mp3,
        ffi::AV_CODEC_ID_OPUS => AudioCodec::Opus,
        ffi::AV_CODEC_ID_VORBIS => AudioCodec::Vorbis,
        ffi::AV_CODEC_ID_AC3 => AudioCodec::Ac3,
        ffi::AV_CODEC_ID_EAC3 => AudioCodec::Eac3,
        ffi::AV_CODEC_ID_DTS => AudioCodec::Dts,
        ffi::AV_CODEC_ID_MP2 => AudioCodec::Mp2,
        ffi::AV_CODEC_ID_FLAC => AudioCodec::Flac,
        ffi::AV_CODEC_ID_ALAC => AudioCodec::Alac,
        _ => pcm_bits(id).map_or(AudioCodec::Other(FourCc([0; 4])), |bits| {
            AudioCodec::Pcm(PcmFormat {
                bits,
                float: matches!(
                    id,
                    ffi::AV_CODEC_ID_PCM_F32LE
                        | ffi::AV_CODEC_ID_PCM_F32BE
                        | ffi::AV_CODEC_ID_PCM_F64LE
                        | ffi::AV_CODEC_ID_PCM_F64BE
                ),
                big_endian: matches!(
                    id,
                    ffi::AV_CODEC_ID_PCM_S16BE
                        | ffi::AV_CODEC_ID_PCM_S24BE
                        | ffi::AV_CODEC_ID_PCM_S32BE
                        | ffi::AV_CODEC_ID_PCM_F32BE
                        | ffi::AV_CODEC_ID_PCM_F64BE
                ),
                signed: bits > 8 || id == ffi::AV_CODEC_ID_PCM_S8,
            })
        }),
    }
}

fn pcm_bits(id: ffi::AVCodecID) -> Option<u16> {
    Some(match id {
        ffi::AV_CODEC_ID_PCM_U8
        | ffi::AV_CODEC_ID_PCM_S8
        | ffi::AV_CODEC_ID_PCM_ALAW
        | ffi::AV_CODEC_ID_PCM_MULAW => 8,
        ffi::AV_CODEC_ID_PCM_S16LE | ffi::AV_CODEC_ID_PCM_S16BE => 16,
        ffi::AV_CODEC_ID_PCM_S24LE | ffi::AV_CODEC_ID_PCM_S24BE => 24,
        ffi::AV_CODEC_ID_PCM_S32LE
        | ffi::AV_CODEC_ID_PCM_S32BE
        | ffi::AV_CODEC_ID_PCM_F32LE
        | ffi::AV_CODEC_ID_PCM_F32BE => 32,
        ffi::AV_CODEC_ID_PCM_F64LE | ffi::AV_CODEC_ID_PCM_F64BE => 64,
        _ => return None,
    })
}

/// How far before a seek target decoding of a stream restarts, in ticks.
///
/// `FFmpeg` gives the doubled rate of an HE-AAC stream, so an ADTS stream's core rate comes from the
/// header of its `first` packet.
fn stream_seek_preroll(parameters: &AVCodecParameters, first: Option<&[u8]>) -> i64 {
    let codec = audio_codec(parameters.codec_id);
    let extradata = codec_parameters_extradata(parameters);
    let config = Some(&*extradata).filter(|bytes| !bytes.is_empty());
    let rate = first
        .filter(|_| codec == AudioCodec::Aac)
        .and_then(alpha2_container::adts_sample_rate)
        .or_else(|| u32::try_from(parameters.sample_rate).ok())
        .unwrap_or(0);
    alpha2_container::audio_seek_preroll(&codec, config, rate).ticks()
}

impl FfmpegAudioDecoder {
    /// Selects strict failure (default) or bounded, reported recovery.
    pub fn set_decode_policy(&mut self, policy: DecodePolicy) {
        self.recovery.policy = policy;
    }

    /// Receives each diagnostic before recovery continues, including before errors.
    pub fn set_decode_reporter(
        &mut self,
        reporter: impl Fn(crate::DecodeDiagnostic) + Send + Sync + 'static,
    ) {
        self.recovery.reporter = Some(Box::new(reporter));
    }

    /// Cumulative corruption and concealment diagnostics, including seeks.
    #[must_use]
    pub fn decode_diagnostics(&self) -> &DecodeDiagnostics {
        &self.recovery.diagnostics
    }

    pub(crate) fn over(sound: ProbedSound, project_sample_rate: u32) -> Result<Self, DecodeError> {
        let (selected, source_channels) = (sound.index, sound.channels);
        let mut sound = sound;
        let decoder = open_audio_decoder(&mut sound.input, selected)?;
        let (speakers, speakers_assumed) = sound.speakers(Some(&decoder))?;
        let stated_end = sound.stated_end();
        let ProbedSound {
            source,
            mut input,
            probe,
            ..
        } = sound;
        let (sample_rate, mut places) = sound_places(&input, selected, source_channels)?;
        let prefetched = read_first_sound(&mut input, selected, &mut places);
        let stream = input
            .streams()
            .get(selected)
            .ok_or(DecodeError::OutOfRange)?;
        let time_base = stream.time_base;
        let unit = (time_base.num.into(), time_base.den.into());
        let first = first_packet(&prefetched, selected).map(packet_bytes);
        let seek_preroll = stream_seek_preroll(&stream.codecpar(), first);
        // ADTS has no timestamps: the `aac` demuxer counts each packet as `frame_size` samples at
        // the starting rate, whatever rate a later header names.
        let made_up = (input.iformat().name() == c"aac")
            .then(|| u32::try_from(stream.codecpar().sample_rate).ok())
            .flatten()
            .filter(|rate| *rate > 0)
            .map(|rate| MadeUpTimestamps {
                rate,
                drift: 0,
                rate_changed: false,
            });
        let places = made_up.is_none().then_some((sample_rate, places));
        let channel_count = speakers.channels();
        let output_layout = ffmpeg_layout(&speakers)?;
        Ok(Self {
            continuity: Continuity::of_sound(source.clone()),
            source,
            input,
            input_position: InputPosition::Opened,
            streams: probe.streams,
            audio_index: selected,
            time_base,
            decoder,
            converter: None,
            sample_rate: project_sample_rate,
            channel_count,
            speakers,
            speakers_assumed,
            output_layout,
            timeline: SourceTimeline::new(project_sample_rate, channel_count, None),
            pending: (0..channel_count).map(|_| VecDeque::new()).collect(),
            next_sample: None,
            last_end: None,
            block_frames: 1_024,
            demux_eof: false,
            decoder_flushed: false,
            recovery: Recovery::new(crate::recovery::time_base(time_base)),
            repair_audio: AudioContinuity::Continuous,
            made_up,
            stretches: places
                .as_ref()
                .is_some_and(|(_, places)| places.is_uneven())
                .then(|| Stretches::new(unit)),
            drift: Drift::new(unit),
            places,
            prefetched,
            frames_placed: 0,
            seek_preroll,
            stated_end,
        })
    }

    /// The speaker each plane feeds: the stream's declared layout, or its count's default.
    #[must_use]
    pub const fn speakers(&self) -> SpeakerLayout {
        self.speakers
    }

    /// Whether the stream declares no layout, so [`Self::speakers`] is a default.
    #[must_use]
    pub const fn speakers_assumed(&self) -> bool {
        self.speakers_assumed
    }

    /// Where the container says the selected stream ends on the source's timeline, if it says so. A
    /// length guessed from the bit rate does not count.
    #[must_use]
    pub(crate) const fn stated_end(&self) -> Option<MediaTime> {
        self.stated_end
    }

    fn stream_start(&self) -> i64 {
        stream_start(&self.input, self.audio_index)
    }

    /// The most decoded samples per channel held at once since the last open or seek.
    #[cfg(test)]
    pub(crate) const fn peak_held_samples(&self) -> usize {
        self.timeline.peak_held()
    }

    /// Goes back to the stream's first packet. An untouched input replays [`Self::prefetched`]; any
    /// other is reopened, since a raw elementary stream cannot seek before its first packet.
    pub(crate) fn reset_to_start(&mut self) -> Result<(), DecodeError> {
        if self.input_position == InputPosition::Opened {
            self.decoder.flush_buffers();
        } else {
            let mut input = open_input(&self.source)?;
            self.decoder = open_audio_decoder(&mut input, self.audio_index)?;
            self.input = input;
            self.input_position = InputPosition::Opened;
            self.prefetched.clear();
        }
        if let Some((_, places)) = &mut self.places {
            places.restart();
        }
        self.restart(None);
        Ok(())
    }

    fn position(
        &mut self,
        target: i64,
        time: MediaTime,
        cancel: &CancelToken,
    ) -> Result<DecodeEvent, DecodeError> {
        let timestamp = av_rescale_q(
            time.ticks()
                .saturating_sub(self.seek_preroll)
                .saturating_sub(self.seek_reach(time)),
            tick_base(),
            self.time_base,
        );
        // Raw elementary streams (MP3, ADTS AAC, AC-3) index from the first packet, so a pre-roll
        // seek before the start fails with -1 (EPERM); reopen instead. The same applies when a rate
        // change has put the made-up timestamps off the audio.
        let rate_changed = self.made_up_rate_changed();
        let from_start = timestamp <= self.stream_start() || rate_changed;
        if from_start {
            self.reset_to_start()?;
        } else {
            interrupt_on_cancel(&self.input, cancel);
            self.input_position = InputPosition::Moved;
            self.prefetched.clear();
            self.input
                .seek(
                    i32::try_from(self.audio_index).map_err(|_| DecodeError::OutOfRange)?,
                    timestamp,
                    i32::try_from(ffi::AVSEEK_FLAG_BACKWARD).expect("seek flag fits i32"),
                )
                .map_err(|error| fatal_demux_failure(&self.input, error, cancel))?;
            self.read_to_find_the_place(av_rescale_q(time.ticks(), tick_base(), self.time_base));
        }
        self.decoder.flush_buffers();
        self.restart(Some(target));
        let mut event = self.decode_next(cancel)?;
        if !from_start && !rate_changed && self.made_up_rate_changed() {
            // The seek landed past a rate change the made-up timestamps hide.
            self.reset_to_start()?;
            self.decoder.flush_buffers();
            self.restart(Some(target));
            event = self.decode_next(cancel)?;
        }
        Ok(event)
    }

    fn seek_reach(&self, target: MediaTime) -> i64 {
        self.places
            .as_ref()
            .map_or(0, |(_, places)| places.seek_reach(target).ticks())
    }

    fn read_to_find_the_place(&mut self, target: i64) {
        let Some((_, places)) = &mut self.places else {
            return;
        };
        places.restart();
        while places.reads_to(target)
            && read_sound_packet(
                &mut self.input,
                self.audio_index,
                places,
                &mut self.prefetched,
            )
        {}
    }

    /// Forgets everything decoded; the next output is no earlier than `first`.
    fn restart(&mut self, first: Option<i64>) {
        self.continuity.sought();
        self.converter = None;
        self.timeline.restart(self.channel_count, first);
        if let Some(stretches) = &mut self.stretches {
            stretches.restart();
        }
        self.drift.restart();
        self.pending.iter_mut().for_each(VecDeque::clear);
        self.next_sample = None;
        self.demux_eof = false;
        self.decoder_flushed = false;
        self.repair_audio = AudioContinuity::Continuous;
        self.recovery.reset_progress();
        if let Some(made_up) = &mut self.made_up {
            made_up.drift = 0;
        }
    }

    fn made_up_rate_changed(&self) -> bool {
        self.made_up
            .as_ref()
            .is_some_and(|made_up| made_up.rate_changed)
    }

    /// The real time of a frame whose demuxer made up `pts` by counting every earlier packet at the
    /// stream's first rate. Other streams return `pts` unchanged.
    fn true_timestamp(&mut self, pts: Option<i64>, rate: u32, samples: i32) -> Option<i64> {
        let time_base = self.time_base;
        let Some(made_up) = &mut self.made_up else {
            return pts;
        };
        let declared = made_up.rate;
        made_up.rate_changed |= rate != declared;
        let corrected = pts.map(|pts| pts.saturating_sub(made_up.drift));
        let (num, den) = (
            i128::from(time_base.num.max(1)),
            i128::from(time_base.den.max(1)),
        );
        let samples = i128::from(samples.max(0));
        // The demuxer's duration rounds down (`compute_pkt_fields`); the
        // frame's own rounds to nearest.
        let counted = samples * den / (i128::from(declared) * num);
        let lasted = (2 * samples * den + i128::from(rate) * num) / (2 * i128::from(rate) * num);
        made_up.drift = made_up
            .drift
            .saturating_add(i64::try_from(counted - lasted).unwrap_or(0));
        corrected
    }

    pub(crate) fn receive_audio_frame(&mut self) -> Result<bool, DecodeError> {
        let mut frame = match self.decoder.receive_frame() {
            Ok(frame) => frame,
            Err(RsmpegError::DecoderDrainError | RsmpegError::DecoderFlushedError) => {
                return Ok(false);
            }
            Err(error) => {
                self.recovery.error(error, "audio receive", None)?;
                self.repair_audio = AudioContinuity::Damaged;
                return Ok(true);
            }
        };
        if frame.flags & i32::try_from(ffi::AV_FRAME_FLAG_CORRUPT).expect("flag fits i32") != 0
            || frame.decode_error_flags != 0
        {
            self.recovery
                .corrupt("audio frame", crate::recovery::pts(frame.pts))?;
            self.repair_audio = AudioContinuity::Damaged;
            return Ok(true);
        }
        let pts = shown_timestamp(&frame);
        let (num, den) = (self.time_base.num.into(), self.time_base.den.into());
        if pts.is_some_and(|pts| !audio_timestamp_in_range(pts, num, den)) {
            self.recovery.corrupt("audio timestamp", pts)?;
            self.repair_audio = AudioContinuity::Damaged;
            return Ok(true);
        }
        self.recovery.progress(pts)?;
        normalize_audio_frame_layout(&mut frame, &self.output_layout)?;
        // A decoder may change rate mid-stream, so check the frame's own rate.
        check_source_sample_rate(i64::from(frame.sample_rate))?;
        let rate = u32::try_from(frame.sample_rate).map_err(|_| DecodeError::OutOfRange)?;
        let pts = self.true_timestamp(pts, rate, frame.nb_samples);
        let planes = frame_planes(&frame, &self.output_layout, &mut self.converter)?;
        self.place_audio(rate, pts, planes)?;
        Ok(true)
    }

    /// Places one decoded frame where its timestamp says.
    ///
    /// A timestamp that [`continues`] the previous end is placed there. Further ahead is a silent
    /// gap; further back repeats samples, which are dropped. After damage the timestamp is trusted
    /// exactly.
    fn place_audio(
        &mut self,
        rate: u32,
        pts: Option<i64>,
        mut planes: Vec<Vec<f32>>,
    ) -> Result<(), DecodeError> {
        let rate_i32 = i32::try_from(rate).map_err(|_| DecodeError::OutOfRange)?;
        let at = pts.map(|pts| {
            av_rescale_q_rnd(
                pts,
                self.time_base,
                ra(1, rate_i32),
                ffi::AV_ROUND_NEAR_INF | ffi::AV_ROUND_PASS_MINMAX,
            )
        });
        let damaged = self.repair_audio == AudioContinuity::Damaged;
        self.repair_audio = AudioContinuity::Continuous;
        self.frames_placed = self.frames_placed.wrapping_add(1);
        if let Some(stretches) = &mut self.stretches {
            let complete = match pts {
                Some(time) => stretches.push(TimedSound {
                    time,
                    cut: 0,
                    rate,
                    planes: std::mem::take(&mut planes),
                    after_damage: damaged,
                }),
                None => stretches.finish(),
            };
            if let Some(sound) = complete {
                self.put(sound)?;
            }
            if planes.is_empty() {
                return Ok(());
            }
        }
        let frames = i64::try_from(planes.first().map_or(0, Vec::len)).unwrap_or(i64::MAX);
        let Some(expected) = self.timeline.expected(rate) else {
            let at = match (at.zip(pts), &self.places) {
                (Some((at, pts)), Some((stated_rate, sound)))
                    if !damaged && *stated_rate == rate =>
                {
                    sound.place(at, frames, pts)
                }
                _ => at.unwrap_or(0),
            };
            return self.timeline.place(rate, at, planes);
        };
        let Some((at, pts)) = at.zip(pts) else {
            if damaged {
                return Err(DecodeError::Adapter(
                    "cannot locate damaged audio gap without PTS".into(),
                ));
            }
            return self.timeline.place(rate, expected, planes);
        };
        let den = i64::from(self.time_base.den.max(1));
        let unit = (i64::from(rate) * i64::from(self.time_base.num) + den - 1) / den;
        if !damaged && continues(at, expected, frames, rate, unit) {
            let by = self.drift.due(pts, at - expected, planes[0].len(), rate);
            if by != 0
                && let Some(moved) = shifted(&planes, by, rate)
            {
                planes = moved;
            }
            return self.timeline.place(rate, expected, planes);
        }
        self.drift.restart();
        self.place_apart(rate, at, expected, planes, damaged)
    }

    fn put(&mut self, sound: PlacedSound) -> Result<(), DecodeError> {
        let PlacedSound {
            at,
            rate,
            planes,
            after_damage,
        } = sound;
        match self.timeline.expected(rate) {
            Some(expected) if expected != at => {
                self.place_apart(rate, at, expected, planes, after_damage)
            }
            _ => self.timeline.place(rate, at, planes),
        }
    }

    fn put_last_stretch(&mut self) -> Result<bool, DecodeError> {
        let last = self.stretches.as_mut().and_then(Stretches::finish);
        last.map_or(Ok(false), |sound| self.put(sound).map(|()| true))
    }

    fn place_apart(
        &mut self,
        rate: u32,
        at: i64,
        expected: i64,
        mut planes: Vec<Vec<f32>>,
        damaged: bool,
    ) -> Result<(), DecodeError> {
        let frames = i64::try_from(planes.first().map_or(0, Vec::len)).unwrap_or(i64::MAX);
        let ahead = at
            .checked_sub(expected)
            .ok_or_else(|| DecodeError::Adapter("audio timestamps are out of range".into()))?;
        if damaged {
            if ahead < 0 || ahead > i64::from(rate) * 10 {
                return Err(DecodeError::Adapter(
                    "damaged audio gap is ambiguous or exceeds 10 seconds".into(),
                ));
            }
            if ahead > 0 {
                self.recovery.audio_gap(
                    self.timeline.output_at(rate, expected),
                    self.timeline.output_at(rate, at),
                    self.sample_rate,
                    "corrupt input",
                )?;
            }
            return self.timeline.place(rate, at, planes);
        }
        if ahead > 0 {
            self.recovery.timestamp_gap(
                self.timeline.output_at(rate, expected),
                self.timeline.output_at(rate, at),
                self.sample_rate,
            );
            return self.timeline.place(rate, at, planes);
        }
        let repeated = usize::try_from(-ahead).unwrap_or(usize::MAX);
        self.recovery.timestamp_overlap(
            self.timeline.output_at(rate, at),
            self.timeline
                .output_at(rate, at.saturating_add(frames.min(-ahead))),
            self.sample_rate,
        );
        for plane in &mut planes {
            plane.drain(..repeated.min(plane.len()));
        }
        self.timeline.place(rate, expected, planes)
    }

    fn end_input(&mut self, cancel: &CancelToken) -> Result<(), DecodeError> {
        self.demux_eof = true;
        self.continuity.end(
            &mut self.input,
            self.audio_index,
            &mut self.recovery,
            cancel,
        )
    }

    fn send_end(&mut self) -> Result<(), DecodeError> {
        match self.decoder.send_packet(None) {
            Ok(()) | Err(RsmpegError::DecoderFlushedError) => self.decoder_flushed = true,
            Err(RsmpegError::DecoderFullError) => {}
            Err(error) => self.recovery.error(error, "flush", None)?,
        }
        Ok(())
    }

    pub(crate) fn fill_pending(
        &mut self,
        frames: usize,
        cancel: &CancelToken,
    ) -> Result<(), DecodeError> {
        interrupt_on_cancel(&self.input, cancel);
        let mut budget = WorkBudget::new();
        let mut foreign = false;
        let mut placed = self.frames_placed;
        loop {
            let held = self.pending.first().map_or(0, VecDeque::len);
            if held >= frames {
                return Ok(());
            }
            // A placed frame is progress even before it reaches the output, so a long
            // seek decode is not cut short.
            if self.frames_placed != placed {
                placed = self.frames_placed;
                budget.progressed();
            }
            // Skipped packets of other streams are not progress: a demuxer that ignores the
            // discard still reads them.
            if std::mem::take(&mut foreign) {
                if cancel.is_cancelled() {
                    return Err(DecodeError::Cancelled);
                }
            } else {
                budget.step(cancel)?;
            }
            if let Some((start, _)) = self.timeline.produce(&mut self.pending, frames - held) {
                if held == 0 {
                    self.next_sample = Some(start);
                }
                continue;
            }
            if self.receive_audio_frame()? {
                continue;
            }
            if self.demux_eof {
                if !self.decoder_flushed {
                    self.send_end()?;
                    continue;
                }
                if self.repair_audio == AudioContinuity::Damaged {
                    // Damage running to the end (Tolerant only) ends the stream at its last healthy
                    // frame; the damage is already reported.
                    self.recovery.damaged_tail("audio")?;
                    self.repair_audio = AudioContinuity::Continuous;
                }
                if self.put_last_stretch()? {
                    continue;
                }
                if !self.timeline.finished() {
                    self.timeline.finish();
                    continue;
                }
                return Ok(());
            }
            self.input_position = InputPosition::Moved;
            let packet = match self
                .prefetched
                .pop_front()
                .unwrap_or_else(|| self.input.read_packet())
            {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.end_input(cancel)?;
                    continue;
                }
                Err(error) => {
                    let error = demux_failure(&self.input, error, cancel)?;
                    self.recovery.error(error, "audio demux", None)?;
                    self.repair_audio = AudioContinuity::Damaged;
                    continue;
                }
            };
            if usize::try_from(packet.stream_index).ok() != Some(self.audio_index) {
                foreign = true;
                continue;
            }
            budget.advanced();
            match self
                .continuity
                .judge(&packet, &mut self.input, &mut self.recovery, cancel)?
            {
                Judged::Whole => {}
                Judged::Corrupt => {
                    self.repair_audio = AudioContinuity::Damaged;
                    continue;
                }
                Judged::Cut => continue,
            }
            submit_packet(
                |drain| {
                    if drain {
                        return self.receive_audio_frame();
                    }
                    match self.decoder.send_packet(Some(&packet)) {
                        Ok(()) => Ok(true),
                        Err(RsmpegError::DecoderFullError) => Ok(false),
                        Err(error) => {
                            self.recovery.error(error, "audio send", Some(packet.pts))?;
                            self.repair_audio = AudioContinuity::Damaged;
                            Ok(true)
                        }
                    }
                },
                &mut budget,
                cancel,
            )?;
        }
    }
}

impl Decoder for FfmpegAudioDecoder {
    fn streams(&self) -> &[StreamInfo] {
        &self.streams
    }
    fn flush(&mut self) -> Result<(), DecodeError> {
        let Some(end) = self.last_end else {
            return self.reset_to_start();
        };
        let ticks =
            i128::from(end) * i128::from(TICKS_PER_SECOND) / i128::from(self.sample_rate.max(1));
        let time = MediaTime::from_ticks(i64::try_from(ticks).unwrap_or(i64::MAX));
        let event = match self.position(end, time, &CancelToken::default()) {
            Err(_) if self.recovery.cut_end().is_some() => DecodeEvent::EndOfStream,
            event => event?,
        };
        self.last_end = Some(end);
        if let DecodeEvent::Audio(block) = event {
            self.next_sample = Some(block.start_sample);
            for (plane, samples) in self.pending.iter_mut().zip(block.channels) {
                for sample in samples.into_iter().rev() {
                    plane.push_front(sample);
                }
            }
        }
        Ok(())
    }
    fn seek(
        &mut self,
        request: DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        let target = request
            .time
            .ticks()
            .saturating_mul(i64::from(self.sample_rate))
            .div_euclid(TICKS_PER_SECOND);
        let event = self.position(target, request.time, cancel)?;
        if matches!(event, DecodeEvent::EndOfStream) {
            return Err(DecodeError::OutOfRange);
        }
        Ok(DecodeResult { request, event })
    }
    fn decode_next(&mut self, cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        self.fill_pending(self.block_frames, cancel)?;
        let frames = self
            .pending
            .first()
            .map_or(0, VecDeque::len)
            .min(self.block_frames);
        if frames == 0 {
            self.recovery.past_cut()?;
            return Ok(DecodeEvent::EndOfStream);
        }
        let start_sample = self.next_sample.unwrap_or(0);
        let block = AudioBlock {
            start_sample,
            sample_rate: self.sample_rate,
            speakers: self.speakers,
            channels: self
                .pending
                .iter_mut()
                .map(|channel| channel.drain(..frames).collect())
                .collect(),
        };
        let end = start_sample.saturating_add(i64::try_from(frames).unwrap_or(i64::MAX));
        self.next_sample = Some(end);
        self.last_end = Some(end);
        Ok(DecodeEvent::Audio(block))
    }
    fn cut_end(&self) -> Option<MediaTime> {
        self.recovery.cut_end()
    }
}

/// Opens the decoder for stream `stream_index` and discards every other stream.
fn open_audio_decoder(
    input: &mut DemuxInput,
    stream_index: usize,
) -> Result<AVCodecContext, DecodeError> {
    input.discard_all_but(stream_index);
    let stream = input
        .streams()
        .get(stream_index)
        .ok_or(DecodeError::OutOfRange)?;
    let parameters = stream.codecpar();
    let codec = AVCodec::find_decoder(parameters.codec_id)
        .ok_or_else(|| DecodeError::Unsupported("audio decoder is unavailable".into()))?;
    allowed_decoder(&codec)?;
    let mut decoder = AVCodecContext::new(&codec);
    decoder.apply_codecpar(&parameters).map_err(adapter_error)?;
    decoder.set_pkt_timebase(stream.time_base);
    decoder.open(None).map_err(adapter_error)?;
    Ok(decoder)
}

pub(crate) fn frame_planes(
    frame: &AVFrame,
    layout: &AVChannelLayout,
    converter: &mut Option<SwrContext>,
) -> Result<Vec<Vec<f32>>, DecodeError> {
    let mut packed = audio_output_frame(frame.sample_rate, layout);
    let mut ready = match converter.take() {
        Some(ready) => ready,
        None => audio_converter(frame, layout)?,
    };
    if let Err(error) = ready.convert_frame(Some(frame), &mut packed) {
        if error.raw_error() != Some(ffi::AVERROR_INPUT_CHANGED) {
            return Err(adapter_error(error));
        }
        ready = audio_converter(frame, layout)?;
        packed = audio_output_frame(frame.sample_rate, layout);
        ready
            .convert_frame(Some(frame), &mut packed)
            .map_err(adapter_error)?;
    }
    *converter = Some(ready);
    // At one rate `swresample` holds nothing back: what goes in comes out.
    if packed.nb_samples != frame.nb_samples {
        return Err(DecodeError::Adapter(format!(
            "converting {} decoded audio samples gave {}",
            frame.nb_samples, packed.nb_samples
        )));
    }
    let channels = usize::try_from(layout.nb_channels).unwrap_or(0);
    let mut planes = vec![VecDeque::new(); channels];
    append_interleaved_audio(&packed, &mut planes)?;
    Ok(planes.into_iter().map(Vec::from).collect())
}

/// Accepted source sample rates (1 kHz to 768 kHz, the `alpha2_audio::Resampler` range).
pub const SOURCE_SAMPLE_RATES: std::ops::RangeInclusive<u32> = 1_000..=768_000;

fn check_source_sample_rate(rate: i64) -> Result<(), DecodeError> {
    if u32::try_from(rate).is_ok_and(|rate| SOURCE_SAMPLE_RATES.contains(&rate)) {
        return Ok(());
    }
    Err(DecodeError::Unsupported(format!(
        "the source's audio is {rate} Hz, and alpha2 reads audio from {} Hz to {} Hz",
        SOURCE_SAMPLE_RATES.start(),
        SOURCE_SAMPLE_RATES.end()
    )))
}

/// Converts a frame to packed `f32` in the stream's layout `output`, keeping its rate; a frame with
/// a different layout is rematrixed.
pub(crate) fn audio_converter(
    frame: &AVFrame,
    output: &AVChannelLayout,
) -> Result<SwrContext, DecodeError> {
    if frame.sample_rate <= 0 || frame.format == ffi::AV_SAMPLE_FMT_NONE {
        return Err(DecodeError::Adapter(
            "decoded audio frame has an incomplete format".into(),
        ));
    }
    // Borrowed, never cloned: rsmpeg 0.18's `AVChannelLayout::clone` copies into uninitialized
    // memory that `av_channel_layout_copy` first frees.
    let input_layout = frame.ch_layout();
    let mut converter = SwrContext::new(
        output,
        ffi::AV_SAMPLE_FMT_FLT,
        frame.sample_rate,
        &input_layout,
        frame.format,
        frame.sample_rate,
    )
    .map_err(adapter_error)?;
    converter.init().map_err(adapter_error)?;
    Ok(converter)
}

/// The speaker each channel of `layout` feeds; all [`Speaker::Unnamed`] for a count-only layout.
pub(crate) fn layout_speakers(layout: &AVChannelLayout) -> Vec<Speaker> {
    let channels = alpha2_ffmpeg_bridge::channel_layout_channels(layout);
    if channels.is_empty() {
        return vec![Speaker::Unnamed; usize::try_from(layout.nb_channels).unwrap_or(0)];
    }
    channels
        .into_iter()
        .map(|channel| Speaker::from_ffmpeg_channel(i64::from(channel)))
        .collect()
}

/// `speakers` as an `FFmpeg` layout: native order when possible, custom otherwise.
pub(crate) fn ffmpeg_layout(speakers: &SpeakerLayout) -> Result<AVChannelLayout, DecodeError> {
    let channels = speakers
        .speakers()
        .iter()
        .map(|speaker| {
            ffi::AVChannel::try_from(speaker.ffmpeg_channel()).unwrap_or(ffi::AV_CHAN_UNKNOWN)
        })
        .collect::<Vec<_>>();
    alpha2_ffmpeg_bridge::channel_layout_of(&channels).map_err(|error| {
        DecodeError::Adapter(format!(
            "could not lay out audio channels {}: {error:?}",
            speakers.describe()
        ))
    })
}

fn unsupported_channels(channels: usize) -> DecodeError {
    DecodeError::Unsupported(format!(
        "audio with {channels} channels is unsupported: the engine takes 1 to {MAX_AUDIO_CHANNELS}"
    ))
}

fn check_audio_channels(channels: usize) -> Result<(), DecodeError> {
    if (1..=MAX_AUDIO_CHANNELS).contains(&channels) {
        Ok(())
    } else {
        Err(unsupported_channels(channels))
    }
}

/// Gives a frame whose layout names no speakers (`UNSPEC`, `AMBISONIC`, or a custom order with
/// unknown channels) the layout it is converted to, so `swresample` copies it channel for channel.
///
/// With the stream's count that is the stream's layout; with another count it is that count's
/// default, rematrixed where possible. Left `UNSPEC`, `swresample` would resolve the input itself,
/// see a format change and return `AVERROR_INPUT_CHANGED` on every retry.
pub(crate) fn normalize_audio_frame_layout(
    frame: &mut AVFrame,
    stream: &AVChannelLayout,
) -> Result<(), DecodeError> {
    let (channels, named) = {
        let layout = frame.ch_layout();
        let named = matches!(
            layout.order,
            ffi::AV_CHANNEL_ORDER_NATIVE | ffi::AV_CHANNEL_ORDER_CUSTOM
        ) && !layout_speakers(&layout).contains(&Speaker::Unnamed);
        (layout.nb_channels, named)
    };
    if channels <= 0 {
        return Err(DecodeError::Adapter(
            "decoded audio frame has no channels".into(),
        ));
    }
    if named {
        return Ok(());
    }
    if channels == stream.nb_channels {
        return replace_layout(frame, stream);
    }
    let count = usize::try_from(channels).map_err(|_| DecodeError::OutOfRange)?;
    let speakers = SpeakerLayout::default_for(count).ok_or_else(|| unsupported_channels(count))?;
    replace_layout(frame, &ffmpeg_layout(&speakers)?)
}

fn replace_layout(frame: &mut AVFrame, layout: &AVChannelLayout) -> Result<(), DecodeError> {
    alpha2_ffmpeg_bridge::set_frame_layout(frame, layout).map_err(|error| {
        DecodeError::Adapter(format!(
            "could not lay out a decoded audio frame: {error:?}"
        ))
    })
}

pub(crate) fn audio_output_frame(sample_rate: i32, layout: &AVChannelLayout) -> AVFrame {
    let mut frame = AVFrame::new();
    frame.set_format(ffi::AV_SAMPLE_FMT_FLT);
    frame.set_sample_rate(sample_rate);
    let mut owned = AVChannelLayout::from_nb_channels(1);
    owned.copy(layout);
    frame.set_ch_layout(owned.into_inner());
    frame
}

pub(crate) fn append_interleaved_audio(
    frame: &AVFrame,
    output: &mut [VecDeque<f32>],
) -> Result<(), DecodeError> {
    let packed = alpha2_ffmpeg_bridge::audio_f32_interleaved(frame).map_err(adapter_error)?;
    if output.is_empty() || packed.len() % output.len() != 0 {
        return Err(DecodeError::Adapter(
            "FFmpeg returned a partial audio frame".into(),
        ));
    }
    for frame in packed.chunks_exact(output.len()) {
        for (channel, sample) in output.iter_mut().zip(frame) {
            channel.push_back(*sample);
        }
    }
    Ok(())
}

/// Whether an `AVCodecHWConfig`'s `methods` include `method`.
///
/// `bindgen` types the enum constants unsigned on Linux, macOS and `MinGW` and `int` on MSVC,
/// so both sides are widened.
pub(crate) fn has_hw_config_method(methods: i32, method: impl Into<i64>) -> bool {
    i64::from(methods) & method.into() != 0
}

/// A seek position below any indexed timestamp, for reading from a stream's first packet.
///
/// MPEG-TS needs it because its first packet's decode time precedes the stream start time. A
/// demuxer that refuses such a time (the generic search AVI uses) is sought to the start time.
const STREAM_START_SEEK: i64 = i64::MIN / 2;

enum Landing {
    /// The frame presented at the time.
    Presented(RawFrame),
    /// The first frame decoded was already later than the time.
    Late(RawFrame),
    /// No frame before the end of the stream.
    Empty,
}

impl NativeDecoder {
    /// Selects strict failure (default) or bounded, reported recovery.
    pub fn set_decode_policy(&mut self, policy: DecodePolicy) {
        self.recovery.policy = policy;
    }

    /// Sets the project's declared color for this source, which replaces the frame and stream tags.
    /// `None` leaves the tags in charge.
    pub fn declare_color(&mut self, color: Option<ColorMetadata>) {
        self.declared_color = color;
    }

    /// Where `frame`'s chroma sits as its codec defines it; only hardware sessions report it.
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    pub(crate) fn picture_chroma_location(&self, frame: &AVFrame) -> alpha2_media::ChromaLocation {
        crate::convert::decoded_chroma_location(self.decoder.codec_id, frame.chroma_location)
    }

    /// The color `frame` is shown with: the declaration, else the frame's tags, else the stream's.
    pub(crate) fn picture_color(&self, frame: &AVFrame) -> Option<ColorMetadata> {
        self.declared_color
            .or_else(|| frame_color_metadata(self.decoder.codec_id, frame))
            .or(self.color)
    }

    /// Receives each diagnostic before recovery continues, including before errors.
    pub fn set_decode_reporter(
        &mut self,
        reporter: impl Fn(crate::DecodeDiagnostic) + Send + Sync + 'static,
    ) {
        self.recovery.reporter = Some(Box::new(reporter));
    }

    /// Cumulative corruption and concealment diagnostics, including seeks.
    #[must_use]
    pub fn decode_diagnostics(&self) -> &DecodeDiagnostics {
        &self.recovery.diagnostics
    }

    /// Opens the deterministically selected video stream.
    ///
    /// # Errors
    /// Returns an error when no decodable video stream exists.
    pub fn open(source: impl Into<SourceLocation>) -> Result<Self, DecodeError> {
        Self::open_with_threads(source, codec_thread_budget())
    }

    /// Opens the selected stream with an explicit `FFmpeg` worker allocation.
    ///
    /// # Errors
    /// Returns an error when no decodable video stream exists.
    pub fn open_with_threads(
        source: impl Into<SourceLocation>,
        threads: i64,
    ) -> Result<Self, DecodeError> {
        if !(1..=64).contains(&threads) {
            return Err(DecodeError::OutOfRange);
        }
        let source = source.into();
        let mut input = open_input(&source)?;
        let probed = probe_context(&input, &source)?;
        let video_index = probed.selected_video.ok_or_else(|| {
            DecodeError::Unsupported("resource has no decodable video stream".into())
        })?;
        input.discard_all_but(video_index);
        let selected = probed
            .streams
            .iter()
            .find(|stream| stream.index == video_index)
            .ok_or(DecodeError::OutOfRange)?;
        if let Some((width, height)) = selected.uncropped_dimensions() {
            check_frame_size(width, height)?;
        }
        let orientation = selected.orientation;
        let sample_aspect_ratio = selected.sample_aspect_ratio;
        let container_crop = selected.container_crop;
        // HDR decodes like any 10-bit stream; the renderer tone-maps it or the project refuses it.
        let color = selected.color;
        let alpha = selected.alpha.carried();
        let (recipe, dropped_layer) = {
            let stream = &input.streams()[video_index];
            let parameters = stream.codecpar();
            let recipe = OpenRecipe {
                codec: software_video_decoder(parameters.codec_id)?,
                parameters: parameters.clone(),
                time_base: stream.time_base,
                threads,
                has_later_entry: false,
                #[cfg(all(
                    any(target_os = "linux", target_os = "macos", target_os = "windows"),
                    feature = "hwdecode"
                ))]
                hardware: None,
            };
            (recipe, session_dropped_layer(&parameters, alpha))
        };
        let time_base = recipe.time_base;
        let decoder = recipe.open()?;
        let (prefetched, clock) = read_picture_clock(&mut input, video_index, time_base);
        let (alpha, alpha_dropped) = alpha_companion(
            alpha,
            &prefetched,
            video_index,
            decoder.codec_id,
            threads,
            time_base,
        )?;
        let expected = ExpectedPictures::of(decoder.codec_id, &recipe.record());
        Ok(Self {
            time_base,
            continuity: Continuity::of_pictures(source.clone()),
            input,
            streams: probed.streams,
            video_index,
            decoder,
            recipe,
            next_record: None,
            next_packet_refusal: None,
            draining: false,
            entry_refusal: None,
            orientation,
            sample_aspect_ratio,
            container_crop,
            color,
            declared_color: None,
            video_scaler: crate::convert::FrameScaler::default(),
            pending: VecDeque::new(),
            demux_eof: false,
            decoder_flushed: false,
            stages: DecodeStageTimings::default(),
            first_video_pts: None,
            last_returned: None,
            resume_after: None,
            recovery: Recovery::new(crate::recovery::time_base(time_base)),
            clock,
            times: PictureTimes::new(stores_decode_order(first_packet(&prefetched, video_index))),
            expected,
            prefetched,
            dropped_layer: alpha_dropped.or(dropped_layer),
            alpha,
        })
    }

    /// Opens one hardware decode session for `spec` on an existing device.
    ///
    /// Failures carry a typed reason so callers can record why a source fell back.
    #[cfg(all(
        any(target_os = "linux", target_os = "macos", target_os = "windows"),
        feature = "hwdecode"
    ))]
    #[allow(clippy::too_many_lines)]
    pub(crate) fn open_hardware(
        source: impl Into<SourceLocation>,
        threads: i64,
        device: AVHWDeviceContext,
        spec: &HardwareDecoderSpec<'_>,
    ) -> Result<Self, HardwareOpenError> {
        use crate::video_frame::HardwareDecodeFallback::{
            DecoderOpenFailed, NoHardwareConfig, SourceUnavailable, UnsupportedColor,
        };

        let unavailable = |error| HardwareOpenError::new(SourceUnavailable, error);
        let source = source.into();
        let mut input = open_input(&source).map_err(unavailable)?;
        let probed = probe_context(&input, &source).map_err(unavailable)?;
        let video_index = probed.selected_video.ok_or_else(|| {
            HardwareOpenError::new(
                SourceUnavailable,
                DecodeError::Unsupported("resource has no decodable video stream".into()),
            )
        })?;
        input.discard_all_but(video_index);
        let selected = probed
            .streams
            .iter()
            .find(|stream| stream.index == video_index)
            .ok_or_else(|| HardwareOpenError::new(SourceUnavailable, DecodeError::OutOfRange))?;
        if let Some((width, height)) = selected.uncropped_dimensions() {
            check_frame_size(width, height).map_err(unavailable)?;
        }
        let orientation = selected.orientation;
        let sample_aspect_ratio = selected.sample_aspect_ratio;
        let container_crop = selected.container_crop;
        let color = selected.color;
        let alpha = selected.alpha.carried();
        if selected.color.is_some_and(ColorMetadata::is_hdr) {
            return Err(HardwareOpenError::new(
                UnsupportedColor,
                DecodeError::Unsupported("hardware export currently supports SDR only".into()),
            ));
        }
        let (recipe, dropped_layer) = {
            let stream = &input.streams()[video_index];
            let parameters = stream.codecpar();
            let dropped_layer = session_dropped_layer(&parameters, alpha);
            if alpha == Some(SourceAlpha::HevcAuxiliaryLayer)
                && spec.hevc_alpha_base_layer != crate::video_frame::HevcAlphaBaseLayer::AsCoded
            {
                return Err(HardwareOpenError::new(
                    crate::video_frame::HardwareDecodeFallback::AlphaChannel,
                    DecodeError::Unsupported(format!(
                        "{} decode changes the range of an HEVC stream with an alpha layer",
                        spec.backend
                    )),
                ));
            }
            let preferred = AVCodec::find_decoder(parameters.codec_id).ok_or_else(|| {
                HardwareOpenError::new(
                    NoHardwareConfig,
                    DecodeError::Unsupported("selected video codec has no decoder".into()),
                )
            })?;
            allowed_decoder(&preferred)
                .map_err(|error| HardwareOpenError::new(NoHardwareConfig, error))?;
            if let Some(codecs) = spec.hardware_codecs {
                let listed = hardware_codec_name(parameters.codec_id);
                if !listed.is_some_and(|name| codecs.contains(&name)) {
                    let name = listed.map_or_else(
                        || preferred.name().to_string_lossy().into_owned(),
                        str::to_owned,
                    );
                    return Err(HardwareOpenError::new(
                        NoHardwareConfig,
                        DecodeError::Unsupported(format!(
                            "{} has no hardware decoder for {name} here",
                            spec.backend
                        )),
                    ));
                }
            }
            let supported = |codec: &AVCodecRef<'_>| {
                (0..)
                    .map_while(|index| codec.hw_config(index))
                    .any(|config| {
                        config.device_type == spec.device_type
                            && config.pix_fmt == spec.pixel_format
                            && (!spec.require_device_context
                                || has_hw_config_method(
                                    config.methods,
                                    ffi::AV_CODEC_HW_CONFIG_METHOD_HW_DEVICE_CTX,
                                ))
                    })
            };
            let Some(codec) =
                registered_video_decoders(parameters.codec_id).find(|codec| supported(codec))
            else {
                return Err(HardwareOpenError::new(
                    NoHardwareConfig,
                    DecodeError::Unsupported(format!(
                        "decoder {} has no {} hardware configuration",
                        preferred.name().to_string_lossy(),
                        spec.backend
                    )),
                ));
            };
            // FFmpeg's hwaccels output no plane of a format's own alpha.
            if let Some(alpha @ SourceAlpha::Planar) = alpha {
                return Err(HardwareOpenError::new(
                    crate::video_frame::HardwareDecodeFallback::AlphaChannel,
                    DecodeError::Unsupported(format!(
                        "the stream carries alpha ({}), which {} decode drops",
                        alpha.as_str(),
                        spec.backend
                    )),
                ));
            }
            check_hardware_sample_profile(parameters.format, spec)?;
            let recipe = OpenRecipe {
                codec,
                parameters: parameters.clone(),
                time_base: stream.time_base,
                threads,
                has_later_entry: false,
                hardware: Some(HardwareRecipe {
                    device,
                    backend: spec.backend,
                    keeps_leading_crop: spec.keeps_leading_crop,
                    get_format: spec.get_format,
                }),
            };
            recipe.check_leading_crop()?;
            (recipe, dropped_layer)
        };
        let time_base = recipe.time_base;
        let decoder = recipe
            .open()
            .map_err(|error| HardwareOpenError::new(DecoderOpenFailed, error))?;
        let (prefetched, clock) = read_picture_clock(&mut input, video_index, time_base);
        let (alpha, alpha_dropped) = alpha_companion(
            alpha,
            &prefetched,
            video_index,
            decoder.codec_id,
            threads,
            time_base,
        )
        .map_err(|error| HardwareOpenError::new(DecoderOpenFailed, error))?;
        let expected = ExpectedPictures::of(decoder.codec_id, &recipe.record());
        Ok(Self {
            time_base,
            continuity: Continuity::of_pictures(source.clone()),
            input,
            streams: probed.streams,
            video_index,
            decoder,
            recipe,
            next_record: None,
            next_packet_refusal: None,
            draining: false,
            entry_refusal: None,
            orientation,
            sample_aspect_ratio,
            container_crop,
            color,
            declared_color: None,
            video_scaler: crate::convert::FrameScaler::default(),
            pending: VecDeque::new(),
            demux_eof: false,
            decoder_flushed: false,
            stages: DecodeStageTimings::default(),
            first_video_pts: None,
            last_returned: None,
            resume_after: None,
            recovery: Recovery::hardware(crate::recovery::time_base(time_base)),
            clock,
            times: PictureTimes::new(stores_decode_order(first_packet(&prefetched, video_index))),
            expected,
            prefetched,
            dropped_layer: alpha_dropped.or(dropped_layer),
            alpha,
        })
    }

    /// Whether this decoder decodes an alpha stream beside its pictures (VP8 and VP9 alpha).
    #[must_use]
    pub const fn decodes_alpha_stream(&self) -> bool {
        self.alpha.is_some()
    }

    /// What this decoder leaves out (unreadable alpha, extra HEVC layers), or `None`.
    #[must_use]
    pub const fn dropped_layer(&self) -> Option<&DroppedLayer> {
        self.dropped_layer.as_ref()
    }

    /// Takes the spans accumulated since the last call.
    pub(crate) fn take_stage_timings(&mut self) -> DecodeStageTimings {
        std::mem::take(&mut self.stages)
    }

    pub(crate) fn receive_available_raw(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<Option<RawFrame>, DecodeError> {
        if self.alpha.is_none() {
            let Some(picture) = self.receive_picture(cancel)? else {
                return Ok(None);
            };
            self.recovery.progress(shown_timestamp(&picture))?;
            return Ok(Some(RawFrame::opaque(picture)));
        }
        loop {
            let companion = self.alpha.as_mut().expect("an alpha companion");
            if let Some(pair) = companion.next_pair(&mut self.recovery)? {
                self.recovery.progress(shown_timestamp(&pair))?;
                return Ok(Some(pair));
            }
            let Some(picture) = self.receive_picture(cancel)? else {
                return Ok(None);
            };
            self.alpha
                .as_mut()
                .expect("an alpha companion")
                .hold_picture(picture);
        }
    }

    fn receive_picture(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<Option<DecodedFrame>, DecodeError> {
        let mut budget = WorkBudget::new();
        loop {
            budget.step(cancel)?;
            let started = Instant::now();
            let received = DecodedFrame::receive(&mut self.decoder);
            self.stages.receive_frame = self.stages.receive_frame.saturating_add(started.elapsed());
            match received {
                Ok(mut frame) => {
                    let missing = self.expected.came(crate::recovery::pts(frame.pts));
                    self.report_missing(missing)?;
                    let duration = self.packet_duration();
                    self.times
                        .place(&mut frame, self.decoder.has_b_frames, duration);
                    if frame.flags
                        & i32::try_from(ffi::AV_FRAME_FLAG_CORRUPT).expect("flag fits i32")
                        != 0
                        || frame.decode_error_flags != 0
                    {
                        self.recovery
                            .corrupt("video frame", crate::recovery::pts(frame.pts))?;
                        continue;
                    }
                    #[cfg(test)]
                    VIDEO_FRAMES_DECODED.with(|decoded| decoded.set(decoded.get() + 1));
                    return Ok(Some(frame));
                }
                Err(RsmpegError::DecoderDrainError | RsmpegError::DecoderFlushedError) => {
                    return Ok(None);
                }
                Err(error) => {
                    self.decoder_error(error, "video receive", None)?;
                }
            }
        }
    }

    pub(crate) fn convert_received(
        &mut self,
        frame: &RawFrame,
    ) -> Result<DecodedVideoFrame, DecodeError> {
        // HDR frames keep their components and color for the renderer to tone-map or refuse.
        let declared = self.picture_color(frame);
        let times = (
            self.raw_frame_pts(frame)?,
            timestamp(frame.duration, self.time_base),
        );
        let started = Instant::now();
        let converted = convert_video_frame(
            frame,
            frame.alpha().map(crate::alpha::FrameAlpha::Decoded),
            self.decoder.codec_id,
            times,
            declared.unwrap_or(ColorMetadata::UNDECLARED),
            &mut self.video_scaler,
        );
        self.stages.convert = self.stages.convert.saturating_add(started.elapsed());
        self.stages.conversions = self.stages.conversions.saturating_add(1);
        let mut converted = converted?;
        // With no declared color the frame goes untagged, so the renderer applies and reports the
        // same fallback. A repack to the identity matrix keeps the color it names.
        if declared.is_none() && converted.color == Some(ColorMetadata::UNDECLARED) {
            converted.color = None;
        }
        converted.visible_rect = self.container_crop.of(converted.visible_rect);
        converted.orientation = self.orientation;
        converted.sample_aspect_ratio = self.picture_sample_aspect_ratio(frame);
        Ok(converted)
    }

    /// The pixel aspect ratio `frame` is shown with: the container's declaration, else the
    /// picture's own (broadcast streams may change it), else the probed one.
    pub(crate) fn picture_sample_aspect_ratio(&self, frame: &AVFrame) -> SampleAspectRatio {
        // A ratio the container declares is the probed one, and overrides the picture's.
        if is_still(&self.input)
            || declared_sar(self.input.streams()[self.video_index].sample_aspect_ratio).is_some()
        {
            return self.sample_aspect_ratio;
        }
        declared_sar(frame.sample_aspect_ratio).unwrap_or(self.sample_aspect_ratio)
    }

    pub(crate) fn raw_frame_pts(&self, frame: &AVFrame) -> Result<MediaTime, DecodeError> {
        shown_timestamp(frame)
            .and_then(|pts| timestamp(pts, self.time_base))
            .map(|stored| self.clock.place(stored))
            .ok_or(DecodeError::OutOfRange)
    }

    /// Drops queued packets and frames, keeping the stream selection.
    pub(crate) fn flush_video(&mut self) {
        let started = Instant::now();
        self.recovery.reset_progress();
        self.times.flush();
        self.expected.flush();
        self.continuity.sought();
        self.decoder.flush_buffers();
        if let Some(companion) = &mut self.alpha {
            companion.flush();
        }
        self.stages.seek = self.stages.seek.saturating_add(started.elapsed());
        self.pending.clear();
        self.draining = false;
        self.next_packet_refusal = None;
        for packet in std::mem::take(&mut self.prefetched) {
            if let Ok(Some(packet)) = packet {
                self.note_record(&packet);
            }
        }
        self.demux_eof = false;
        self.decoder_flushed = false;
    }

    /// Seeks to `target` and returns the last raw frame at or before
    /// [`Self::presentation_deadline`], backing off exponentially if MPEG-TS/PS or open-GOP
    /// seeking lands past the deadline.
    ///
    /// # Errors
    /// Returns cancellation, seek, decode, or [`DecodeError::OutOfRange`] (empty stream) errors.
    pub(crate) fn seek_raw(
        &mut self,
        target: MediaTime,
        cancel: &CancelToken,
    ) -> Result<RawFrame, DecodeError> {
        self.resume_after = None;
        let frame = self.seek_presented(target, cancel)?;
        self.last_returned = self.raw_frame_pts(&frame).ok();
        Ok(frame)
    }

    fn seek_presented(
        &mut self,
        target: MediaTime,
        cancel: &CancelToken,
    ) -> Result<RawFrame, DecodeError> {
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        let start_time = self.input.streams()[self.video_index].start_time;
        let stream_start = timestamp(start_time, self.time_base).unwrap_or(MediaTime::ZERO);
        let deadline = self.presentation_deadline(target);
        let latest = self.clock.stored_until(deadline);
        let mut back_off = 0_i64;
        loop {
            // Seek from the deadline: a keyframe within the slack after the target
            // is the frame shown there.
            let from = MediaTime::from_ticks(latest.ticks().saturating_sub(back_off));
            let from_start =
                from <= stream_start || self.first_video_pts.is_some_and(|first| deadline < first);
            if from_start {
                self.rewind_video(cancel)?;
            } else {
                // Rounded down, so a time just before a keyframe never seeks onto it.
                let position = av_rescale_q_rnd(
                    from.ticks(),
                    tick_base(),
                    self.time_base,
                    ffi::AV_ROUND_DOWN,
                );
                self.seek_video_to(position, cancel)?;
            }
            if let Some(companion) = &mut self.alpha {
                companion.restarted_from_stream_start(from_start);
            }
            let mut first = None;
            let landing = self.present_after_seek(target, &mut first, cancel)?;
            if from_start {
                // Read from the first packet, the first frame out is the stream's first frame.
                self.first_video_pts = first.or(self.first_video_pts);
            }
            match landing {
                Landing::Presented(frame) => return Ok(frame),
                Landing::Late(frame) if from_start || first == self.first_video_pts => {
                    return Ok(frame);
                }
                Landing::Empty if from_start => {
                    self.recovery.past_cut()?;
                    return Err(DecodeError::OutOfRange);
                }
                Landing::Late(_) | Landing::Empty => {}
            }
            back_off = if back_off == 0 {
                TICKS_PER_SECOND
            } else {
                back_off.saturating_mul(2)
            };
        }
    }

    fn rewind_video(&mut self, cancel: &CancelToken) -> Result<(), DecodeError> {
        if let Err(error) = self.seek_video_to(STREAM_START_SEEK, cancel) {
            if error == DecodeError::Cancelled {
                return Err(error);
            }
            let start_time = self.input.streams()[self.video_index].start_time;
            let start = if start_time == ffi::AV_NOPTS_VALUE {
                0
            } else {
                start_time
            };
            self.seek_video_to(start, cancel)?;
        }
        Ok(())
    }

    fn seek_video_to(&mut self, position: i64, cancel: &CancelToken) -> Result<(), DecodeError> {
        interrupt_on_cancel(&self.input, cancel);
        let seek_started = Instant::now();
        let sought = self.input.seek(
            i32::try_from(self.video_index).map_err(|_| DecodeError::OutOfRange)?,
            position,
            i32::try_from(ffi::AVSEEK_FLAG_BACKWARD).expect("seek flag fits i32"),
        );
        self.stages.seek = self.stages.seek.saturating_add(seek_started.elapsed());
        self.stages.seeks = self.stages.seeks.saturating_add(1);
        sought.map_err(|error| fatal_demux_failure(&self.input, error, cancel))?;
        self.flush_video();
        Ok(())
    }

    /// Decodes from a seek's landing to the frame presented at `target`, noting in `first` when the
    /// first decoded frame is presented.
    fn present_after_seek(
        &mut self,
        target: MediaTime,
        first: &mut Option<MediaTime>,
        cancel: &CancelToken,
    ) -> Result<Landing, DecodeError> {
        let deadline = self.presentation_deadline(target);
        let mut presented: Option<RawFrame> = None;
        let mut budget = WorkBudget::new();
        loop {
            budget.step(cancel)?;
            let Some(raw) = self.decode_raw_step(cancel)? else {
                let Some(presented) = presented else {
                    return Ok(Landing::Empty);
                };
                self.recovery.past_cut_at(target)?;
                return Ok(Landing::Presented(presented));
            };
            // A keyframe far before the target takes long to decode from, and is still progress.
            budget.progressed();
            #[cfg(test)]
            crate::recovery::take_frame_delay();
            let pts = self.raw_frame_pts(&raw)?;
            first.get_or_insert(pts);
            if pts > deadline {
                return Ok(match presented {
                    Some(frame) => {
                        self.pending.push_front(raw);
                        Landing::Presented(frame)
                    }
                    None => Landing::Late(raw),
                });
            }
            // A frame between the target and its deadline is the one shown.
            if pts >= target {
                return Ok(Landing::Presented(raw));
            }
            presented = Some(raw);
        }
    }

    /// How far after a time a frame may be stored and still be the one shown at it
    /// ([`alpha2_time::presentation_slack`]).
    #[must_use]
    pub const fn presentation_slack(&self) -> MediaTime {
        self.clock.slack()
    }

    /// The latest timestamp a frame may carry and still be shown at `time`: `time` plus
    /// [`Self::presentation_slack`].
    #[must_use]
    pub fn presentation_deadline(&self, time: MediaTime) -> MediaTime {
        time.presentation_deadline(self.clock.slack())
    }

    /// The last keyframe shown at or before `time` that the container's index names, `None` when it
    /// names none. An index filled while reading (Matroska without Cues, a transport stream) can
    /// miss a later one.
    #[must_use]
    pub fn keyframe_before(&self, time: MediaTime) -> Option<MediaTime> {
        let reorder = MediaTime::from_ticks(av_rescale_q(
            i64::from(self.decoder.has_b_frames.max(0)),
            self.frame_duration()?,
            tick_base(),
        ));
        let time = time.checked_sub(reorder)?;
        let mut until = av_rescale_q_rnd(
            self.clock.stored_until(time).ticks(),
            tick_base(),
            self.time_base,
            ffi::AV_ROUND_DOWN,
        );
        loop {
            let keyframe = self.input.keyframe_before(self.video_index, until)?;
            let shown = self.clock.place(timestamp(keyframe, self.time_base)?);
            if shown <= time {
                return shown.checked_add(reorder);
            }
            until = keyframe.checked_sub(1)?;
        }
    }

    /// The span of the frames a seek costs until the decoder gives its first one: those its frame
    /// threads hold and drop, as many again to fill them, and the reordered ones.
    #[must_use]
    pub fn refill(&self) -> MediaTime {
        let frames = self
            .recipe
            .threads
            .saturating_mul(2)
            .saturating_add(i64::from(self.decoder.has_b_frames.max(0)));
        self.frame_duration().map_or(MediaTime::ZERO, |duration| {
            MediaTime::from_ticks(av_rescale_q(frames, duration, tick_base()))
        })
    }

    fn packet_duration(&self) -> Option<i64> {
        self.frame_duration()
            .map(|duration| av_rescale_q(1, duration, self.time_base))
    }

    fn frame_duration(&self) -> Option<AVRational> {
        let rate = self.input.streams()[self.video_index].avg_frame_rate;
        (rate.num > 0 && rate.den > 0).then(|| ra(rate.den, rate.num))
    }

    /// When the frame the next [`Decoder::decode_next`] returns is presented, or `None` at the end.
    ///
    /// The frame is decoded now and kept for that call, so a caller can find the frame shown at a
    /// time without consuming the next one.
    ///
    /// # Errors
    /// Returns cancellation and decode failures.
    pub fn peek_video_pts(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<Option<MediaTime>, DecodeError> {
        self.peek_raw_pts(cancel)
    }

    /// Whether the frame the next [`Decoder::decode_next`] returns is shown at `time` rather than the
    /// one before it. The frame is decoded now and kept.
    ///
    /// # Errors
    /// Returns cancellation and decode failures, also for a time past the end of a file that is cut
    /// short.
    pub fn next_is_shown_at(
        &mut self,
        time: MediaTime,
        cancel: &CancelToken,
    ) -> Result<bool, DecodeError> {
        let Some(pts) = self.peek_raw_pts(cancel)? else {
            self.recovery.past_cut_at(time)?;
            return Ok(false);
        };
        Ok(pts <= self.presentation_deadline(time))
    }

    /// The presentation time of the frame `decode_raw_next` returns next (decoded now and
    /// kept); `None` at the end.
    ///
    /// # Errors
    /// Returns cancellation and decode failures.
    pub(crate) fn peek_raw_pts(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<Option<MediaTime>, DecodeError> {
        let Some(raw) = self.decode_resumed(cancel)? else {
            return Ok(None);
        };
        let pts = self.raw_frame_pts(&raw);
        self.pending.push_front(raw);
        pts.map(Some)
    }

    pub(crate) fn decode_raw_next(
        &mut self,
        cancel: &CancelToken,
    ) -> Result<Option<RawFrame>, DecodeError> {
        let frame = self.decode_resumed(cancel)?;
        match &frame {
            Some(frame) => self.last_returned = self.raw_frame_pts(frame).ok(),
            None => self.recovery.past_cut()?,
        }
        Ok(frame)
    }

    fn decode_resumed(&mut self, cancel: &CancelToken) -> Result<Option<RawFrame>, DecodeError> {
        loop {
            let Some(frame) = self.decode_raw_step(cancel)? else {
                return Ok(None);
            };
            if let Some(after) = self.resume_after {
                if self.raw_frame_pts(&frame).is_ok_and(|pts| pts <= after) {
                    continue;
                }
                self.resume_after = None;
            }
            return Ok(Some(frame));
        }
    }

    fn note_record(&mut self, packet: &AVPacket) {
        if usize::try_from(packet.stream_index).ok() != Some(self.video_index) {
            return;
        }
        let announced =
            alpha2_ffmpeg_bridge::packet_side_data(packet, ffi::AV_PKT_DATA_NEW_EXTRADATA);
        if let Some(record) = announced {
            self.next_record = (record != self.recipe.record()).then(|| record.to_vec());
        }
    }

    fn drain_before_change(&mut self) -> Result<(), DecodeError> {
        match self.decoder.send_packet(None) {
            Ok(()) | Err(RsmpegError::DecoderFlushedError) => {}
            Err(RsmpegError::DecoderFullError) => return Ok(()),
            Err(error) => self.decoder_error(error, "flush", None)?,
        }
        self.draining = true;
        Ok(())
    }

    fn change_after_draining(&mut self) -> Result<(), DecodeError> {
        self.draining = false;
        if let Some(refused) = self.next_packet_refusal.take() {
            self.entry_refusal = Some(refused.reason);
            return Err(refused.source);
        }
        let Some(record) = &self.next_record else {
            return Ok(());
        };
        match self.recipe.open_with(record) {
            Ok(decoder) => {
                self.decoder = decoder;
                self.expected = ExpectedPictures::of(self.decoder.codec_id, record);
                self.next_record = None;
                Ok(())
            }
            Err((reason, error)) => {
                self.entry_refusal = Some(reason);
                Err(error)
            }
        }
    }

    fn decoder_error(
        &mut self,
        error: RsmpegError,
        stage: &'static str,
        pts: Option<i64>,
    ) -> Result<(), DecodeError> {
        #[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
        if let Some(refused) = alpha2_ffmpeg_bridge::refused_size(&self.decoder) {
            self.entry_refusal = Some(HardwareDecodeFallback::UnsupportedSize);
            return Err(refused_size(&self.decoder, refused));
        }
        if self.recipe.awaits_hardware_format(&self.decoder)
            || self.recovery.awaits_first_hardware_picture()
        {
            self.entry_refusal = Some(HardwareDecodeFallback::DecoderOpenFailed);
            return Err(if self.recipe.has_later_entry {
                refused_entry(&error)
            } else {
                DecodeError::Unsupported(format!(
                    "the hardware decoder failed before its first frame: {error}"
                ))
            });
        }
        self.recovery
            .video_decoder_error(self.decoder.codec_id, error, stage, pts)?;
        self.expected
            .damage_reported(pts.and_then(crate::recovery::pts));
        Ok(())
    }

    fn report_missing(&mut self, missing: Option<Missing>) -> Result<(), DecodeError> {
        let Some(Missing { first, count }) = missing else {
            return Ok(());
        };
        let detail = format!("the decoder gave no picture for {count} packets");
        self.recovery
            .corrupt_with_detail("video missing picture", Some(first), Some(detail))
    }

    fn send_end(&mut self) -> Result<(), DecodeError> {
        match self.decoder.send_packet(None) {
            Ok(()) | Err(RsmpegError::DecoderFlushedError) => {}
            Err(RsmpegError::DecoderFullError) => return Ok(()),
            Err(error) => return self.decoder_error(error, "flush", None),
        }
        if let Some(companion) = &mut self.alpha {
            companion.send_end(&mut self.recovery)?;
        }
        self.decoder_flushed = true;
        Ok(())
    }

    fn end_input(&mut self, cancel: &CancelToken) -> Result<(), DecodeError> {
        self.demux_eof = true;
        self.continuity.end(
            &mut self.input,
            self.video_index,
            &mut self.recovery,
            cancel,
        )
    }

    fn decode_raw_step(&mut self, cancel: &CancelToken) -> Result<Option<RawFrame>, DecodeError> {
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        if let Some(frame) = self.pending.pop_front() {
            return Ok(Some(frame));
        }
        interrupt_on_cancel(&self.input, cancel);
        let mut budget = WorkBudget::new();
        let mut foreign = false;
        loop {
            // Another stream's packet is skipped, not work (see `fill_pending`).
            if std::mem::take(&mut foreign) {
                if cancel.is_cancelled() {
                    return Err(DecodeError::Cancelled);
                }
            } else {
                budget.step(cancel)?;
            }
            if let Some(frame) = self.pending.pop_front() {
                return Ok(Some(frame));
            }
            if let Some(frame) = self.receive_available_raw(cancel)? {
                return Ok(Some(frame));
            }
            if self.draining {
                let missing = self.expected.drained();
                self.report_missing(missing)?;
                self.change_after_draining()?;
                continue;
            }
            if self.demux_eof {
                if !self.decoder_flushed {
                    self.send_end()?;
                    continue;
                }
                let missing = self.expected.drained();
                self.report_missing(missing)?;
                self.recovery.video_eof()?;
                return Ok(None);
            }
            let demux_started = Instant::now();
            let packet = self
                .prefetched
                .pop_front()
                .unwrap_or_else(|| self.input.read_packet());
            self.stages.demux = self.stages.demux.saturating_add(demux_started.elapsed());
            #[cfg(test)]
            take_read_delay();
            let packet = match packet {
                Ok(Some(packet)) => packet,
                Ok(None) => {
                    self.end_input(cancel)?;
                    continue;
                }
                Err(error) => {
                    let error = demux_failure(&self.input, error, cancel)?;
                    self.recovery.error(error, "video demux", None)?;
                    continue;
                }
            };
            if usize::try_from(packet.stream_index).ok() != Some(self.video_index) {
                foreign = true;
                continue;
            }
            budget.advanced();
            self.note_record(&packet);
            match self
                .continuity
                .judge(&packet, &mut self.input, &mut self.recovery, cancel)?
            {
                Judged::Whole => {}
                Judged::Corrupt | Judged::Cut => continue,
            }
            if self.next_record.is_none() {
                self.next_packet_refusal = self.recipe.packet_refusal(&packet);
            }
            if self.next_record.is_some() || self.next_packet_refusal.is_some() {
                self.prefetched.push_front(Ok(Some(packet)));
                self.drain_before_change()?;
                continue;
            }
            submit_packet(
                |drain| {
                    if drain {
                        return self.drain_into_pending(cancel);
                    }
                    self.send_to_decoder(&packet)
                },
                &mut budget,
                cancel,
            )?;
            if let Some(companion) = &mut self.alpha {
                companion.send(&packet, &mut self.recovery)?;
            }
        }
    }
}

impl NativeDecoder {
    fn send_to_decoder(&mut self, packet: &AVPacket) -> Result<bool, DecodeError> {
        let started = Instant::now();
        let sent = self.decoder.send_packet(Some(packet));
        self.stages.send_packet += started.elapsed();
        match sent {
            Ok(()) => {
                self.times.sent(packet);
                self.expected.sent(packet);
                Ok(true)
            }
            Err(RsmpegError::DecoderFullError) => Ok(false),
            Err(error) => {
                self.decoder_error(error, "video send", Some(packet.pts))?;
                Ok(true)
            }
        }
    }

    fn drain_into_pending(&mut self, cancel: &CancelToken) -> Result<bool, DecodeError> {
        let corrupt_before = self.recovery.diagnostics.corrupt_packets.len();
        let taken_before = self.alpha.as_ref().map(AlphaCompanion::pictures_taken);
        if let Some(frame) = self.receive_available_raw(cancel)? {
            self.pending.push_back(frame);
            return Ok(true);
        }
        Ok(
            self.recovery.diagnostics.corrupt_packets.len() > corrupt_before
                || self.alpha.as_ref().map(AlphaCompanion::pictures_taken) != taken_before,
        )
    }
}

impl Decoder for NativeDecoder {
    fn streams(&self) -> &[StreamInfo] {
        &self.streams
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        let cancel = CancelToken::default();
        let Some(last) = self.last_returned else {
            self.resume_after = None;
            self.rewind_video(&cancel)?;
            if let Some(companion) = &mut self.alpha {
                companion.restarted_from_stream_start(true);
            }
            return Ok(());
        };
        let landed = self.seek_presented(last, &cancel)?;
        if self.raw_frame_pts(&landed).is_ok_and(|pts| pts > last) {
            self.pending.push_front(landed);
        }
        self.resume_after = Some(last);
        Ok(())
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        let raw = self.seek_raw(request.time, cancel)?;
        let frame = self.convert_received(&raw)?;
        Ok(DecodeResult {
            request,
            event: DecodeEvent::Video(frame),
        })
    }

    fn decode_next(&mut self, cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        match self.decode_raw_next(cancel)? {
            Some(frame) => Ok(DecodeEvent::Video(self.convert_received(&frame)?)),
            None => Ok(DecodeEvent::EndOfStream),
        }
    }

    fn cut_end(&self) -> Option<MediaTime> {
        self.recovery.cut_end()
    }
}

/// Decoders that open without a hardware session and then fail every packet (`FFmpeg`'s own `av1`
/// answers `ENOSYS`). The pinned SDK decodes AV1 with libdav1d instead.
const HWACCEL_ONLY_DECODERS: &[&str] = &["av1"];

/// Every decoder registered for `codec_id`, preferred first. External software decoders are
/// preferred, yet only `FFmpeg`'s own `av1` carries hardware configurations, so hardware sessions
/// look through all of them.
pub(crate) fn registered_video_decoders(
    codec_id: ffi::AVCodecID,
) -> impl Iterator<Item = AVCodecRef<'static>> {
    AVCodec::iterate().filter(move |codec| {
        codec.id == codec_id
            && AVCodec::find_decoder_by_name(codec.name())
                .is_some_and(|found| found.as_ptr() == codec.as_ptr())
    })
}

/// The first decoder `FFmpeg` would pick for a software session, skipping hardware-only ones.
pub(crate) fn software_video_decoder(
    codec_id: ffi::AVCodecID,
) -> Result<AVCodecRef<'static>, DecodeError> {
    let Some(preferred) = AVCodec::find_decoder(codec_id) else {
        return Err(DecodeError::Unsupported(
            "selected video codec has no decoder".into(),
        ));
    };
    allowed_decoder(&preferred)?;
    let hardware_only =
        |codec: &AVCodecRef<'_>| HWACCEL_ONLY_DECODERS.contains(&&*codec.name().to_string_lossy());
    if !hardware_only(&preferred) {
        return Ok(preferred);
    }
    let experimental = i32::try_from(ffi::AV_CODEC_CAP_EXPERIMENTAL).unwrap_or(0);
    AVCodec::iterate()
        .find(|codec| {
            codec.id == codec_id
                && AVCodec::find_decoder_by_name(codec.name())
                    .is_some_and(|found| found.as_ptr() == codec.as_ptr())
                && codec.capabilities & experimental == 0
                && !hardware_only(codec)
        })
        .ok_or_else(|| DecodeError::Unsupported(hardware_only_reason(&preferred)))
}

const HEVC_ALPHA_NOT_DECODED: &str = "alpha in an HEVC auxiliary layer is not decoded";
const NO_ALPHA_STREAM: &str = "its blocks carry no alpha data";

/// Why a software session would decode `stream` without its alpha, for conform reports.
#[must_use]
pub fn alpha_dropped_reason(stream: &StreamInfo) -> Option<&'static str> {
    match stream.alpha.carried()? {
        SourceAlpha::HevcAuxiliaryLayer => Some(HEVC_ALPHA_NOT_DECODED),
        SourceAlpha::BlockAddition | SourceAlpha::Planar => None,
    }
}

fn alpha_companion(
    alpha: Option<SourceAlpha>,
    prefetched: &Prefetched,
    video_index: usize,
    codec_id: ffi::AVCodecID,
    threads: i64,
    time_base: AVRational,
) -> Result<(Option<AlphaCompanion>, Option<DroppedLayer>), DecodeError> {
    if alpha != Some(SourceAlpha::BlockAddition) {
        return Ok((None, None));
    }
    if !first_packet(prefetched, video_index).is_some_and(crate::alpha::carries_alpha_stream) {
        return Ok((
            None,
            Some(DroppedLayer {
                code: "alpha-dropped",
                reason: NO_ALPHA_STREAM.to_owned(),
            }),
        ));
    }
    Ok((
        Some(AlphaCompanion::open(codec_id, threads, time_base)?),
        None,
    ))
}

/// `FFmpeg` decodes no HEVC auxiliary alpha layer or MV-HEVC view.
fn session_dropped_layer(
    parameters: &rsmpeg::avcodec::AVCodecParameters,
    alpha: Option<SourceAlpha>,
) -> Option<DroppedLayer> {
    let dropped = |code, reason: &str| {
        Some(DroppedLayer {
            code,
            reason: reason.to_owned(),
        })
    };
    match alpha {
        Some(SourceAlpha::HevcAuxiliaryLayer) => dropped("alpha-dropped", HEVC_ALPHA_NOT_DECODED),
        None if parameters.codec_id == ffi::AV_CODEC_ID_HEVC
            && alpha2_container::parameter_sets::hevc_layers(
                &alpha2_ffmpeg_bridge::codec_parameters_extradata(parameters),
            ) == Some(alpha2_container::parameter_sets::HevcLayers::Extra) =>
        {
            dropped(
                "extra-layers-dropped",
                "the HEVC layers besides the base layer are not decoded",
            )
        }
        _ => None,
    }
}

fn source_alpha(
    metadata: Option<rsmpeg::avutil::AVDictionaryRef<'_>>,
    parameters: &rsmpeg::avcodec::AVCodecParameters,
) -> StreamAlpha {
    let tagged = metadata
        .and_then(|metadata| {
            metadata
                .get(c"alpha_mode", None, 0)
                .map(|entry| entry.value().to_bytes() == b"1")
        })
        .unwrap_or(false);
    match parameters.codec_id {
        ffi::AV_CODEC_ID_VP8 | ffi::AV_CODEC_ID_VP9 if tagged => {
            return StreamAlpha::Carried(SourceAlpha::BlockAddition);
        }
        ffi::AV_CODEC_ID_HEVC
            if alpha2_container::parameter_sets::hevc_layers(
                &alpha2_ffmpeg_bridge::codec_parameters_extradata(parameters),
            ) == Some(alpha2_container::parameter_sets::HevcLayers::AuxiliaryAlpha) =>
        {
            return StreamAlpha::Carried(SourceAlpha::HevcAuxiliaryLayer);
        }
        _ => {}
    }
    match alpha2_ffmpeg_bridge::sample_profile(parameters.format) {
        None => StreamAlpha::Unknown,
        Some(profile) if profile.has_alpha => StreamAlpha::Carried(SourceAlpha::Planar),
        Some(_) => StreamAlpha::Opaque,
    }
}

fn hardware_only_reason(decoder: &AVCodecRef<'_>) -> String {
    let name = decoder.name().to_string_lossy();
    format!(
        "{name} needs a hardware decoder; this runtime has no software {} decoder",
        name.to_uppercase()
    )
}

/// Why this runtime cannot decode `stream` without a hardware session, or `None` when software can
/// (some preferred decoders are hardware-only; AV1 needs libdav1d).
#[must_use]
pub fn software_decode_unsupported(stream: &StreamInfo) -> Option<String> {
    if stream.kind != StreamKind::Video {
        return None;
    }
    let name = CString::new(stream.codec.as_str()).ok()?;
    let decoder = AVCodec::find_decoder_by_name(&name)?;
    software_video_decoder(decoder.id)
        .err()
        .map(|error| match error {
            DecodeError::Unsupported(reason) => reason,
            error => error.to_string(),
        })
}

/// Unpadded bytes of one picture of `format`, or `None` for a format `FFmpeg` does not know.
fn decoded_frame_bytes(format: i32, (width, height): (u32, u32)) -> Option<u64> {
    let size = rsmpeg::avutil::AVImage::get_buffer_size(
        format,
        i32::try_from(width).ok()?,
        i32::try_from(height).ok()?,
        1,
    )?;
    u64::try_from(size).ok().filter(|bytes| *bytes > 0)
}

/// The `FFmpeg` name a device's hardware codec list uses for `codec_id`.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
const fn hardware_codec_name(codec_id: ffi::AVCodecID) -> Option<&'static str> {
    match codec_id {
        ffi::AV_CODEC_ID_H264 => Some("h264"),
        ffi::AV_CODEC_ID_HEVC => Some("hevc"),
        ffi::AV_CODEC_ID_VP9 => Some("vp9"),
        ffi::AV_CODEC_ID_AV1 => Some("av1"),
        _ => None,
    }
}

#[cfg(all(any(target_os = "linux", target_os = "windows"), feature = "hwdecode"))]
fn refused_size(
    decoder: &AVCodecContext,
    refused: alpha2_ffmpeg_bridge::RefusedSize,
) -> DecodeError {
    const BACKEND: &str = if cfg!(target_os = "windows") {
        "D3D12VA"
    } else {
        "Vulkan"
    };
    let codec = hardware_codec_name(decoder.codec_id).unwrap_or("this codec");
    DecodeError::Unsupported(format!(
        "{BACKEND} decodes {codec} from {}x{} on this GPU; the picture is {}x{}",
        refused.minimum.width, refused.minimum.height, refused.width, refused.height
    ))
}

/// Rejects sample formats with no resident presentation path.
///
/// Only 8-bit 4:2:0, or 10-bit where the renderer presents it, reaches the GPU path; refusing at
/// open avoids a mid-export surface failure. An undeclared format is left to the import check.
#[cfg(all(
    any(target_os = "linux", target_os = "macos", target_os = "windows"),
    feature = "hwdecode"
))]
fn check_hardware_sample_profile(
    format: ffi::AVPixelFormat,
    spec: &HardwareDecoderSpec<'_>,
) -> Result<(), HardwareOpenError> {
    let Some(profile) = alpha2_ffmpeg_bridge::sample_profile(format) else {
        return Ok(());
    };
    let maximum_depth = if spec.ten_bit { 10 } else { 8 };
    if profile.is_yuv_420 && !profile.has_alpha && profile.bit_depth <= maximum_depth {
        return Ok(());
    }
    Err(HardwareOpenError::new(
        crate::video_frame::HardwareDecodeFallback::UnsupportedProfile,
        DecodeError::Unsupported(format!(
            "{} decode does not present {}-bit {} input",
            spec.backend,
            profile.bit_depth,
            if profile.is_yuv_420 {
                "4:2:0"
            } else {
                "non-4:2:0"
            }
        )),
    ))
}

/// Demuxers a source may open with, by `FFmpeg` short name. Each reads only the file it is given;
/// demuxers that open other files (HLS, `ffconcat`, image-sequence patterns) are excluded so an
/// asset cannot pull in media a request never named.
pub(crate) const SOURCE_CONTAINERS: &CStr =
    c"mov,matroska,mpegts,avi,mp3,aac,wav,flac,ogg,png_pipe,jpeg_pipe,webp_pipe,gif";

/// Decoders a source may select, by `FFmpeg` name: the codecs alpha2 documents and tests and
/// mainstream production codecs. A stream of any other codec is `Unsupported`, unless the process
/// allowed every decoder ([`allow_every_decoder`]).
pub const SOURCE_DECODERS: &[&str] = &[
    // Video.
    "h264",
    "hevc",
    "vp8",
    "vp9",
    "av1",
    "libdav1d",
    "mpeg4",
    "mpeg2video",
    "mpeg1video",
    "prores",
    "dnxhd",
    "ffv1",
    "v210",
    "mjpeg",
    "qtrle",
    "rawvideo",
    "png",
    "webp",
    "gif",
    // Audio.
    "aac",
    "aac_latm",
    "mp3float",
    "mp3",
    "mp2",
    "mp2float",
    "opus",
    "libopus",
    "vorbis",
    "flac",
    "alac",
    "ac3",
    "eac3",
    "dca",
    "pcm_s16le",
    "pcm_s16be",
    "pcm_s24le",
    "pcm_s24be",
    "pcm_s32le",
    "pcm_s32be",
    "pcm_f32le",
    "pcm_f32be",
    "pcm_f64le",
    "pcm_f64be",
    "pcm_u8",
    "pcm_s8",
    "pcm_alaw",
    "pcm_mulaw",
];

/// Codecs whose alpha a source keeps, by codec id, each with the [`SOURCE_DECODERS`] entry that
/// decodes it.
pub const ALPHA_DECODERS: &[(&str, &str)] = &[
    ("ffv1", "ffv1"),
    ("gif", "gif"),
    ("png", "png"),
    ("prores", "prores"),
    ("qtrle", "qtrle"),
    ("rawvideo", "rawvideo"),
    ("vp8", "vp8"),
    ("vp9", "vp9"),
];

/// The [`ALPHA_DECODERS`] codecs whose decoder the linked `FFmpeg` has.
#[must_use]
pub fn alpha_decode_codecs() -> Vec<&'static str> {
    let present = source_decoders();
    ALPHA_DECODERS
        .iter()
        .filter(|(_, decoder)| present.contains(decoder))
        .map(|(codec, _)| *codec)
        .collect()
}

static EVERY_DECODER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Lets sources select every decoder of the linked `FFmpeg`, not only [`SOURCE_DECODERS`], for
/// the rest of the process. A process setting for integrators who decode only trusted files.
pub fn allow_every_decoder() {
    EVERY_DECODER.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
pub(crate) fn set_every_decoder(every: bool) {
    EVERY_DECODER.store(every, std::sync::atomic::Ordering::Relaxed);
}

/// Whether [`allow_every_decoder`] was called.
#[must_use]
pub fn every_decoder_allowed() -> bool {
    EVERY_DECODER.load(std::sync::atomic::Ordering::Relaxed)
}

/// The [`SOURCE_DECODERS`] the linked `FFmpeg` has.
#[must_use]
pub fn source_decoders() -> Vec<&'static str> {
    SOURCE_DECODERS
        .iter()
        .copied()
        .filter(|name| {
            CString::new(*name)
                .ok()
                .and_then(|name| AVCodec::find_decoder_by_name(&name))
                .is_some()
        })
        .collect()
}

/// Refuses a decoder outside [`SOURCE_DECODERS`] unless every decoder is allowed.
pub(crate) fn allowed_decoder(codec: &AVCodecRef<'_>) -> Result<(), DecodeError> {
    let name = codec.name().to_string_lossy();
    if every_decoder_allowed() || SOURCE_DECODERS.contains(&&*name) {
        Ok(())
    } else {
        Err(DecodeError::Unsupported(format!(
            "the {name} decoder is not one alpha2 decodes sources with"
        )))
    }
}

/// [`SOURCE_DECODERS`] as `FFmpeg`'s `codec_whitelist`, or `None` when every decoder is allowed.
fn decoder_whitelist() -> Option<&'static CStr> {
    static LIST: std::sync::OnceLock<CString> = std::sync::OnceLock::new();
    (!every_decoder_allowed()).then(|| {
        LIST.get_or_init(|| {
            CString::new(SOURCE_DECODERS.join(",")).expect("decoder names have no NUL")
        })
        .as_c_str()
    })
}

/// Opens a source with [`SOURCE_CONTAINERS`]: a file through the `file` protocol only, so nothing
/// reaches past a local path, or a remote object through its own reader, which may open nothing
/// else; probing opens [`SOURCE_DECODERS`] only.
pub(crate) fn open_input(source: &SourceLocation) -> Result<DemuxInput, DecodeError> {
    #[cfg(test)]
    INPUTS_OPENED.with(|opened| opened.set(opened.get() + 1));
    still_info(source)?;
    let opened = match source {
        SourceLocation::File(path) => alpha2_ffmpeg_bridge::open_input(
            InputLocation::File(path),
            SOURCE_CONTAINERS,
            decoder_whitelist(),
        ),
        SourceLocation::Remote(object) => {
            let open =
                || -> std::io::Result<Box<dyn InputReader>> { Ok(Box::new(object.reader())) };
            let shown = object.shown_url();
            let custom = CustomInput {
                name: shown.rsplit('/').next().unwrap_or(shown),
                length: object.len(),
                open: &open,
            };
            alpha2_ffmpeg_bridge::open_input(
                InputLocation::Custom(&custom),
                SOURCE_CONTAINERS,
                decoder_whitelist(),
            )
        }
    };
    let mut input = opened.map_err(|error| match error {
        OpenInputError::Path(error) => DecodeError::Unsupported(format!("media path {error}")),
        OpenInputError::Refused(format) => DecodeError::Unsupported(format!(
            "the file is {format} input, which is not a container alpha2 reads"
        )),
        OpenInputError::Read(error) => read_failure(&error),
        OpenInputError::Ffmpeg(error) => adapter_error(error),
    })?;
    crate::picture_edits::place_pictures(&mut input, source)?;
    Ok(input)
}

/// A source reader's failure as the decode error it is.
pub(crate) fn read_failure(error: &std::io::Error) -> DecodeError {
    alpha2_host_media::remote::decode_error(error)
        .unwrap_or_else(|| DecodeError::Adapter(format!("the source could not be read: {error}")))
}

/// `FFmpeg` learns the size and the turn of a PNG, JPEG or WebP only by decoding it.
pub(crate) fn still_info(source: &SourceLocation) -> Result<Option<StillInfo>, DecodeError> {
    match source {
        SourceLocation::File(path) => {
            read_still_info(std::fs::File::open(path).map_err(|error| read_failure(&error))?)
        }
        SourceLocation::Remote(object) => read_still_info(object.reader()),
    }
}

pub(crate) fn read_still_info(source: impl Read + Seek) -> Result<Option<StillInfo>, DecodeError> {
    let (mut source, failure) = Watched::new(source, &CancelToken::default());
    let mut signature = Vec::with_capacity(12);
    let read = source.by_ref().take(12).read_to_end(&mut signature);
    let still = read.is_ok() && still_format(&signature).is_some();
    let info = still.then(|| probe_still_file(&mut source));
    if let Some(error) = failure.take() {
        return Err(read_failure(&error));
    }
    match info {
        Some(Err(error @ DecodeError::Unsupported(_))) => Err(error),
        info => Ok(info.and_then(Result::ok)),
    }
}

#[cfg(test)]
thread_local! {
    /// How many inputs [`open_input`] has opened on this thread.
    pub(crate) static INPUTS_OPENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many video frames the codec has given a [`NativeDecoder`] on this thread.
    pub(crate) static VIDEO_FRAMES_DECODED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Lets `cancel` interrupt a blocking `FFmpeg` call on `input` (it returns `AVERROR_EXIT`).
pub(crate) fn interrupt_on_cancel(input: &DemuxInput, cancel: &CancelToken) {
    let cancel = cancel.clone();
    input.interrupt_when(move || cancel.is_cancelled());
}

/// A demux or seek failure on `input`, as a cancel when the cancel stopped it and as its reader's
/// failure when the reader failed: neither is damage a decode policy may skip.
pub(crate) fn demux_failure(
    input: &DemuxInput,
    error: RsmpegError,
    cancel: &CancelToken,
) -> Result<RsmpegError, DecodeError> {
    if cancel.is_cancelled() {
        return Err(DecodeError::Cancelled);
    }
    match input.take_read_error() {
        Some(failure) => Err(read_failure(&failure)),
        None => Ok(error),
    }
}

pub(crate) fn fatal_demux_failure(
    input: &DemuxInput,
    error: RsmpegError,
    cancel: &CancelToken,
) -> DecodeError {
    demux_failure(input, error, cancel).map_or_else(|failure| failure, adapter_error)
}

const STILL_IMAGE_FORMATS: [&CStr; 3] = [c"jpeg_pipe", c"png_pipe", c"webp_pipe"];

fn is_still(input: &DemuxInput) -> bool {
    STILL_IMAGE_FORMATS.contains(&input.iformat().name())
}

fn still_image_orientation(
    input: &DemuxInput,
    source: &SourceLocation,
) -> Result<Option<Orientation>, DecodeError> {
    if !is_still(input) {
        return Ok(None);
    }
    Ok(still_info(source)?.map(|still| still.orientation))
}

fn guessed_frame_rate(stream: &rsmpeg::avformat::AVStreamRef<'_>) -> Option<FrameRate> {
    stream
        .guess_framerate()
        .filter(|rate| rate.num > 0 && rate.den > 0)
        .and_then(|rate| {
            FrameRate::new(u32::try_from(rate.num).ok()?, u32::try_from(rate.den).ok()?).ok()
        })
}

/// A stream tag's value; `None` when untagged or empty.
pub(crate) fn metadata_text(
    metadata: Option<rsmpeg::avutil::AVDictionaryRef<'_>>,
    key: &std::ffi::CStr,
) -> Option<String> {
    let metadata = metadata?;
    let entry = metadata.get(key, None, 0)?;
    let value = entry.value().to_string_lossy().trim().to_owned();
    (!value.is_empty()).then_some(value)
}

/// Whether stream `index` has a decoder a source may select.
pub(crate) fn decoder_allowed(input: &DemuxInput, index: usize) -> bool {
    input.streams().get(index).is_some_and(|stream| {
        AVCodec::find_decoder(stream.codecpar().codec_id)
            .is_some_and(|codec| allowed_decoder(&codec).is_ok())
    })
}

#[allow(clippy::too_many_lines)]
pub(crate) fn probe_context(
    input: &DemuxInput,
    source: &SourceLocation,
) -> Result<ProbeResult, DecodeError> {
    let selected_video = input.default_stream(ffi::AVMEDIA_TYPE_VIDEO, |_| true);
    let selected_audio = input.default_stream(ffi::AVMEDIA_TYPE_AUDIO, |index| {
        decoder_allowed(input, index)
    });
    let still_orientation = if selected_video.is_some() {
        still_image_orientation(input, source)?
    } else {
        None
    };
    let still = is_still(input);
    let streams = input
        .streams()
        .iter()
        .enumerate()
        .filter_map(|(index, stream)| {
            let parameters = stream.codecpar();
            let kind = if parameters.codec_type().is_video() {
                StreamKind::Video
            } else if parameters.codec_type().is_audio() {
                StreamKind::Audio
            } else {
                return None;
            };
            let codec = AVCodec::find_decoder(parameters.codec_id).map_or_else(
                || "unknown".to_owned(),
                |codec| codec.name().to_string_lossy().into_owned(),
            );
            let uncropped = (kind == StreamKind::Video).then(|| {
                (
                    u32::try_from(parameters.width).unwrap_or(0),
                    u32::try_from(parameters.height).unwrap_or(0),
                )
            });
            let declared_crop = alpha2_ffmpeg_bridge::stream_crop(&parameters);
            let dimensions = uncropped
                .filter(|(width, height)| *width > 0 && *height > 0)
                .map(|size| declared_crop.size_of(size));
            let frame_rate = guessed_frame_rate(stream);
            Some(StreamInfo {
                index,
                kind,
                codec,
                duration: timestamp(stream.duration, stream.time_base),
                dimensions,
                container_crop: if dimensions == uncropped {
                    ContainerCrop::default()
                } else {
                    declared_crop
                },
                frame_rate,
                sample_rate: (parameters.sample_rate > 0)
                    .then(|| u32::try_from(parameters.sample_rate).unwrap_or(0)),
                channels: (kind == StreamKind::Audio)
                    .then(|| u32::try_from(parameters.ch_layout.nb_channels).unwrap_or(0)),
                orientation: alpha2_ffmpeg_bridge::display_rotation(&parameters)
                    .and_then(orientation_from_display)
                    .or_else(|| still_orientation.filter(|_| Some(index) == selected_video))
                    .unwrap_or_else(|| Orientation::rotated(stream_rotation(stream.metadata()))),
                sample_aspect_ratio: if still {
                    SampleAspectRatio::default()
                } else {
                    guess_sar(stream.sample_aspect_ratio, parameters.sample_aspect_ratio)
                },
                color: if kind == StreamKind::Video {
                    color_metadata(&parameters)
                } else {
                    None
                },
                alpha: if kind == StreamKind::Video {
                    source_alpha(stream.metadata(), &parameters)
                } else {
                    StreamAlpha::Unknown
                },
                frame_bytes: uncropped
                    .and_then(|size| decoded_frame_bytes(parameters.format, size)),
                language: metadata_text(stream.metadata(), c"language"),
                title: metadata_text(stream.metadata(), c"title"),
            })
        })
        .collect();
    let av_time_base = ra(
        1,
        i32::try_from(ffi::AV_TIME_BASE).expect("time base fits i32"),
    );
    let duration = match input.duration_estimation_method {
        ffi::AVFMT_DURATION_FROM_BITRATE => 0,
        _ => input.duration,
    };
    Ok(ProbeResult {
        format: input.iformat().name().to_string_lossy().into_owned(),
        duration: (duration > 0)
            .then(|| MediaTime::from_ticks(av_rescale_q(duration, av_time_base, tick_base()))),
        start: (input.start_time != ffi::AV_NOPTS_VALUE).then(|| {
            MediaTime::from_ticks(av_rescale_q(
                input.start_time,
                ra(
                    1,
                    i32::try_from(ffi::AV_TIME_BASE).expect("time base fits i32"),
                ),
                tick_base(),
            ))
        }),
        streams,
        selected_video,
        selected_audio,
    })
}
