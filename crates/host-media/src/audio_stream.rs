//! Audio decoding over a container reader and a decoder session, placed by timestamp at the
//! project rate.
//!
//! [`AudioStream`] applies what `FFmpeg`'s demuxers and decoders do for the native host: each
//! packet's skip-samples (priming, end padding) are dropped, decoded samples sit at their packet's
//! timestamp with gaps left silent and overlaps dropped, a chunk near its expected start continues
//! there by [`continues`], and everything is resampled to the project rate. A seek decodes from a
//! pre-roll before its target and hands out samples from the target on.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use alpha2_audio::{Drift, PlacedSound, Stretches, TimedSound, shifted};
use alpha2_container::{
    AudioCodec, AudioPlaces, AudioTrack, ContainerReader, CountedTrack, DemuxError, Packet,
    ParametricStereo, PcmFormat, TrackId, TrackInfo, TrackKind, audio_seek_preroll,
};
use alpha2_media::{
    AudioBlock, CancelToken, DecodeError, DecodeEvent, DecodeRequest, DecodeResult, Decoder,
    Orientation, SampleAspectRatio, Speaker, SpeakerLayout, StreamAlpha, StreamInfo, StreamKind,
};
use alpha2_time::{MediaTime, TICKS_PER_SECOND};

use crate::audio_timeline::{SourceTimeline, continues};
use crate::ends::cut_end;
use crate::recovery::{
    DecodeDiagnostic, DecodePolicy, Recovery, WorkBudget, audio_timestamp_in_range,
};
use crate::rematrix::mix_part;
use crate::video_stream::{BackendError, Submit, packet_or_end};

/// Decoded samples from one packet.
#[derive(Clone, Debug, PartialEq)]
pub struct PcmChunk {
    /// The presentation time of the packet it came from, in the track's timescale.
    pub pts: i64,
    /// Samples per second of the decoded audio.
    pub sample_rate: u32,
    /// One plane per channel.
    pub planes: Vec<Vec<f32>>,
    /// The speakers of the planes, when not the stream's: the stream takes its own speakers from
    /// them in its order, a back pair standing in for a side pair it lacks, and drops the rest
    /// (a decoder's silent LFE). `None` means the stream's speakers, in `FFmpeg`'s native channel
    /// order for compressed codecs.
    pub speakers: Option<SpeakerLayout>,
}

/// What an audio session had on a receive.
#[derive(Debug)]
pub enum AudioPoll {
    /// Decoded samples.
    Chunk(PcmChunk),
    /// Nothing yet; submit more input.
    Pending,
    /// Input ended and every sample was given.
    Drained,
}

/// One decoder session for one audio track, used from one thread at a time.
pub trait AudioDecodeBackend: Send {
    /// Queues a packet for decoding.
    ///
    /// # Errors
    /// A lost session, a damaged packet, or a failed decoder.
    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError>;

    /// Takes decoded samples, in packet order. With `wait`, blocks briefly for them.
    ///
    /// # Errors
    /// A lost session or a failed decoder.
    fn receive(&mut self, wait: bool) -> Result<AudioPoll, BackendError>;

    /// No more packets follow until a [`Self::flush`].
    ///
    /// # Errors
    /// A lost session or a failed decoder.
    fn finish_input(&mut self) -> Result<(), BackendError>;

    /// Drops every queued packet and sample.
    ///
    /// # Errors
    /// A lost session or a failed decoder.
    fn flush(&mut self) -> Result<(), BackendError>;
}

/// Opens audio decoder sessions for tracks.
pub trait AudioBackends: Send + Sync {
    /// A session for `track`.
    ///
    /// # Errors
    /// [`BackendError::Unsupported`] when no decoder reads the track.
    fn open(&self, track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError>;
}

/// Decodes PCM tracks itself; other codecs go to `platform`.
pub struct WithPcm<B>(pub B);

impl<B: AudioBackends> AudioBackends for WithPcm<B> {
    fn open(&self, track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
        match track.audio.as_ref().map(|audio| (audio.codec, audio)) {
            Some((AudioCodec::Pcm(format), audio)) => Ok(Box::new(PcmSession::new(
                format,
                audio.sample_rate,
                audio.channels,
            )?)),
            _ => self.0.open(track),
        }
    }
}

/// No platform decoder: only PCM decodes.
#[derive(Clone, Copy, Debug, Default)]
pub struct PcmOnly;

impl AudioBackends for PcmOnly {
    fn open(&self, track: &TrackInfo) -> Result<Box<dyn AudioDecodeBackend>, BackendError> {
        let codec = track.audio.as_ref().map(|audio| audio.codec);
        Err(BackendError::Unsupported(format!(
            "no decoder here reads {codec:?} audio"
        )))
    }
}

/// Interleaved PCM to planar float.
struct PcmSession {
    format: PcmFormat,
    sample_rate: u32,
    channels: usize,
    out: VecDeque<PcmChunk>,
    ended: bool,
}

impl PcmSession {
    fn new(format: PcmFormat, sample_rate: u32, channels: u32) -> Result<Self, BackendError> {
        let supported = matches!(
            (format.float, format.bits),
            (false, 8 | 16 | 24 | 32) | (true, 32 | 64)
        );
        if !supported || channels == 0 || sample_rate == 0 {
            return Err(BackendError::Unsupported(format!(
                "PCM of {} bits ({}) in {channels} channels at {sample_rate} Hz",
                format.bits,
                if format.float { "float" } else { "integer" }
            )));
        }
        Ok(Self {
            format,
            sample_rate,
            channels: usize::try_from(channels).unwrap_or(usize::MAX),
            out: VecDeque::new(),
            ended: false,
        })
    }

    #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
    fn sample(&self, bytes: &[u8]) -> f32 {
        let PcmFormat {
            bits,
            float,
            big_endian,
            signed,
        } = self.format;
        let mut word = [0_u8; 8];
        let width = usize::from(bits / 8);
        for (at, byte) in bytes.iter().take(width).enumerate() {
            let index = if big_endian { width - 1 - at } else { at };
            word[index] = *byte;
        }
        let raw = u64::from_le_bytes(word);
        match (float, bits) {
            (true, 32) => f32::from_bits(u32::try_from(raw & 0xffff_ffff).unwrap_or(0)),
            (true, _) => f64::from_bits(raw) as f32,
            (false, 8) if !signed => (raw as f32 - 128.0) / 128.0,
            (false, _) => {
                let shift = 64 - u32::from(bits);
                let value = (raw << shift).cast_signed() >> shift;
                value as f32 / (1_u64 << (bits - 1)) as f32
            }
        }
    }
}

impl AudioDecodeBackend for PcmSession {
    fn submit(&mut self, packet: &Packet) -> Result<Submit, BackendError> {
        let width = usize::from(self.format.bits / 8);
        let frame = width * self.channels;
        let frames = packet.data.len() / frame;
        let mut planes = vec![Vec::with_capacity(frames); self.channels];
        for index in 0..frames {
            for (channel, plane) in planes.iter_mut().enumerate() {
                let at = index * frame + channel * width;
                plane.push(self.sample(&packet.data[at..at + width]));
            }
        }
        self.out.push_back(PcmChunk {
            pts: packet.pts,
            sample_rate: self.sample_rate,
            planes,
            speakers: None,
        });
        Ok(Submit::Accepted)
    }

    fn receive(&mut self, _wait: bool) -> Result<AudioPoll, BackendError> {
        Ok(match self.out.pop_front() {
            Some(chunk) => AudioPoll::Chunk(chunk),
            None if self.ended => AudioPoll::Drained,
            None => AudioPoll::Pending,
        })
    }

    fn finish_input(&mut self) -> Result<(), BackendError> {
        self.ended = true;
        Ok(())
    }

    fn flush(&mut self) -> Result<(), BackendError> {
        self.out.clear();
        self.ended = false;
        Ok(())
    }
}

/// Samples per block handed out.
const BLOCK_FRAMES: usize = 1_024;

/// Milliseconds each second of audio [`AudioStream::next_block`] hands out takes on top of its
/// work, on every thread, for a test that needs a decode of known length. Test builds only.
#[cfg(any(test, feature = "test-hooks"))]
pub static INJECT_DECODE_DELAY_MS_PER_SECOND: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Input {
    Open,
    Full,
    DrainingToJoin,
    Ended,
    Drained,
}

struct Coding {
    description: u32,
    described: AudioTrack,
    track: TrackInfo,
    speakers: SpeakerLayout,
    may_pair: bool,
    preroll: MediaTime,
}

impl Coding {
    fn of(mut track: TrackInfo, description: u32, project_rate: u32) -> Result<Self, DecodeError> {
        let Some(described) = track.audio.clone() else {
            return Err(DecodeError::Unsupported(format!(
                "track {} is not audio",
                track.id.0
            )));
        };
        let stereo = if described.codec == AudioCodec::Aac && described.channels == 1 {
            alpha2_container::aac_parametric_stereo(Some(&described.codec_private))
        } else {
            ParametricStereo::Absent
        };
        let mut audio = described.clone();
        if stereo == ParametricStereo::Signalled {
            open_as_pair(&mut track, &mut audio);
        }
        let channels = usize::try_from(audio.channels).unwrap_or(0);
        if channels == 0 || channels > alpha2_media::MAX_AUDIO_CHANNELS {
            return Err(DecodeError::Unsupported(format!(
                "audio with {channels} channels"
            )));
        }
        let speakers = decoded_speakers(&audio, channels).ok_or_else(|| {
            DecodeError::Unsupported(format!("no layout for {channels} channels"))
        })?;
        Ok(Self {
            description,
            described,
            speakers,
            may_pair: stereo == ParametricStereo::Possible,
            preroll: seek_preroll(&audio, track.timescale, project_rate),
            track,
        })
    }

    /// Dolby's decoders on phones give mono AC-3 and E-AC-3 as two equal channels.
    fn is_dolby_mono(&self) -> bool {
        self.speakers.channels() == 1
            && matches!(self.described.codec, AudioCodec::Ac3 | AudioCodec::Eac3)
    }

    fn arrange(
        &self,
        planes: Vec<Vec<f32>>,
        order: Option<SpeakerLayout>,
    ) -> Result<(Vec<Vec<f32>>, SpeakerLayout), DecodeError> {
        if self.may_pair && planes.len() == 2 {
            return Ok((planes, SpeakerLayout::STEREO));
        }
        let (planes, order) = if self.is_dolby_mono() && planes.len() == 2 {
            (vec![mean(&planes)], None)
        } else {
            (planes, order)
        };
        let planes = match order.filter(|order| *order != self.speakers) {
            Some(order) => select(planes, order, self.speakers),
            None => planes,
        };
        if planes.len() == self.speakers.channels() {
            Ok((planes, self.speakers))
        } else {
            Err(DecodeError::Adapter(format!(
                "the decoder gave {} channels of a {}-channel track",
                planes.len(),
                self.speakers.channels()
            )))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Parts {
    One,
    Continue,
    StandAlone,
}

#[derive(Clone, Copy)]
struct Submitted {
    hidden: bool,
    part: u32,
    discard: (u32, u32),
}

fn mean(planes: &[Vec<f32>]) -> Vec<f32> {
    planes[0]
        .iter()
        .zip(&planes[1])
        .map(|(left, right)| f32::midpoint(*left, *right))
        .collect()
}

/// An audio track decoded at the project rate.
pub struct AudioStream {
    reader: Box<dyn ContainerReader>,
    track: TrackInfo,
    backends: Arc<dyn AudioBackends>,
    coding: Coding,
    next_coding: Option<Result<Coding, DecodeError>>,
    refused: Option<DecodeError>,
    fed: bool,
    backend: Box<dyn AudioDecodeBackend>,
    project_rate: u32,
    block_frames: usize,
    channels: usize,
    speakers: SpeakerLayout,
    timeline: SourceTimeline,
    pending: Vec<VecDeque<f32>>,
    next_sample: Option<i64>,
    last_end: Option<i64>,
    input: Input,
    pending_packet: Option<Packet>,
    ahead: VecDeque<Result<Option<Packet>, DemuxError>>,
    submitted: HashMap<i64, VecDeque<Submitted>>,
    parts: Parts,
    placed_part: Option<u32>,
    /// Skip-samples a packet left over for the decoded audio after it.
    carried_skip: usize,
    places: AudioPlaces,
    stretches: Option<Stretches>,
    drift: Drift,
    recovery: Recovery,
    damaged: bool,
    info: Vec<StreamInfo>,
}

impl std::fmt::Debug for AudioStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AudioStream")
            .field("track", &self.track.id)
            .finish_non_exhaustive()
    }
}

/// The planes of `to`'s speakers, in its order, from `planes` of `from`'s; `planes` unchanged
/// unless every speaker of `to` has its own plane. A back speaker stands in for the side speaker
/// on its side that `from` lacks, and the other way round, since layouts name the surround pair
/// of a 5.1 either way.
fn select(mut planes: Vec<Vec<f32>>, from: SpeakerLayout, to: SpeakerLayout) -> Vec<Vec<f32>> {
    let from = from.speakers();
    if from.len() != planes.len() {
        return planes;
    }
    let counterpart = |speaker: Speaker| match speaker {
        Speaker::SideLeft => Some(Speaker::BackLeft),
        Speaker::SideRight => Some(Speaker::BackRight),
        Speaker::BackLeft => Some(Speaker::SideLeft),
        Speaker::BackRight => Some(Speaker::SideRight),
        _ => None,
    };
    let find = |speaker: Speaker| from.iter().position(|named| *named == speaker);
    let positions = to
        .speakers()
        .iter()
        .map(|&speaker| {
            find(speaker).or_else(|| {
                counterpart(speaker)
                    .filter(|other| !to.speakers().contains(other))
                    .and_then(find)
            })
        })
        .collect::<Option<Vec<_>>>();
    let Some(positions) = positions.filter(|positions| {
        positions
            .iter()
            .enumerate()
            .all(|(index, position)| !positions[..index].contains(position))
    }) else {
        return planes;
    };
    let mut taken = planes.iter_mut().map(std::mem::take).collect::<Vec<_>>();
    positions
        .into_iter()
        .map(|position| std::mem::take(&mut taken[position]))
        .collect()
}

fn audio_places(
    reader: &mut dyn ContainerReader,
    track: &TrackInfo,
    audio: &AudioTrack,
) -> Result<AudioPlaces, DecodeError> {
    let mut places = AudioPlaces::new(CountedTrack {
        codec: audio.codec,
        config: &audio.codec_private,
        sample_rate: audio.sample_rate,
        channels: audio.channels,
        time_base: (1, i64::from(track.timescale.max(1))),
    });
    while places.scans() {
        let Some(packet) = packet_or_end(reader, track.id)? else {
            break;
        };
        if !packet.hidden {
            places.push(packet.pts, &packet.data);
        }
    }
    places.open();
    Ok(places)
}

fn open_as_pair(track: &mut TrackInfo, audio: &mut AudioTrack) {
    audio.channels = 2;
    audio.speakers = Some(SpeakerLayout::STEREO);
    track.audio = Some(audio.clone());
}

const TRIAL_PACKETS: usize = 16;

const TRIAL_STEPS: usize = 64;

fn decodes_to_a_pair(
    reader: &mut dyn ContainerReader,
    backend: &mut dyn AudioDecodeBackend,
    track: TrackId,
) -> Result<bool, DecodeError> {
    let mut pending: Option<Packet> = None;
    let mut submitted = 0;
    let mut ended = false;
    let mut pair = false;
    for _ in 0..TRIAL_STEPS {
        let Ok(poll) = backend.receive(submitted > 0 || ended || pending.is_some()) else {
            break;
        };
        match poll {
            AudioPoll::Chunk(chunk) => {
                pair = chunk.planes.len() == 2;
                break;
            }
            AudioPoll::Drained => break,
            AudioPoll::Pending => {}
        }
        if ended || (pending.is_none() && submitted == TRIAL_PACKETS) {
            continue;
        }
        if pending.is_none() {
            pending = packet_or_end(reader, track)?;
            if pending.is_none() {
                if backend.finish_input().is_err() {
                    break;
                }
                ended = true;
                continue;
            }
        }
        let Some(packet) = pending.as_ref() else {
            continue;
        };
        match backend.submit(packet) {
            Ok(Submit::Accepted) => {
                pending = None;
                submitted += 1;
            }
            Ok(Submit::Busy) => {}
            Err(_) => break,
        }
    }
    backend.flush()?;
    reader.seek(track, i64::MIN)?;
    Ok(pair)
}

fn seek_preroll(audio: &AudioTrack, timescale: u32, project_rate: u32) -> MediaTime {
    let rate = audio.sample_rate.max(1);
    let ticks = |samples: u64, rate: u32| {
        let ticks = (u128::from(samples) * u128::from(TICKS_PER_SECOND.unsigned_abs()))
            .div_ceil(u128::from(rate.max(1)));
        i64::try_from(ticks).unwrap_or(i64::MAX)
    };
    let config = Some(&audio.codec_private[..]).filter(|config| !config.is_empty());
    let declared = audio
        .seek_preroll
        .filter(|_| audio.codec == AudioCodec::Opus)
        .map_or(0, |samples| ticks(u64::from(samples), 48_000));
    let codec = audio_seek_preroll(&audio.codec, config, rate)
        .ticks()
        .max(declared);
    let unit = ticks(1, timescale);
    let reach = alpha2_audio::Resampler::half_taps_of(rate, project_rate);
    let resampler = ticks(reach.unsigned_abs(), rate);
    MediaTime::from_ticks(codec.saturating_add(unit).saturating_add(resampler))
}

/// The sound of the sample description of `track` with the most channels, among those its packets
/// use; the first of several. `None` for a track without sound.
#[must_use]
pub fn widest_sound(reader: &mut dyn ContainerReader, track: &TrackInfo) -> Option<AudioTrack> {
    let first = track.audio.clone()?;
    let others = later_descriptions(reader, track.id).filter_map(|(_, track)| track.audio);
    Some(others.fold(first, |widest, audio| {
        if audio.channels > widest.channels {
            audio
        } else {
            widest
        }
    }))
}

fn later_descriptions(
    reader: &mut dyn ContainerReader,
    track: TrackId,
) -> impl Iterator<Item = (u32, TrackInfo)> + '_ {
    reader
        .descriptions(track)
        .into_iter()
        .filter(|index| *index != 0)
        .filter_map(move |index| Some((index, reader.description(track, index).ok()?)))
}

fn widest_speakers(
    reader: &mut dyn ContainerReader,
    first: &Coding,
    project_rate: u32,
) -> SpeakerLayout {
    later_descriptions(reader, first.track.id)
        .filter_map(|(index, track)| Coding::of(track, index, project_rate).ok())
        .map(|coding| {
            if coding.described == first.described {
                first.speakers
            } else {
                coding.speakers
            }
        })
        .fold(first.speakers, |widest, speakers| {
            if speakers.channels() > widest.channels() {
                speakers
            } else {
                widest
            }
        })
}

/// What [`Decoder::streams`] tells of audio track `index`.
fn audio_stream_info(index: usize, track: &TrackInfo) -> Option<StreamInfo> {
    let audio = track.audio.as_ref()?;
    Some(StreamInfo {
        index,
        kind: StreamKind::Audio,
        codec: format!("{:?}", audio.codec).to_lowercase(),
        duration: track
            .duration
            .map(|duration| crate::video_stream::to_media_time(duration, track.timescale)),
        dimensions: None,
        container_crop: alpha2_media::ContainerCrop::default(),
        frame_rate: None,
        sample_rate: Some(audio.sample_rate),
        channels: Some(audio.channels),
        orientation: Orientation::default(),
        sample_aspect_ratio: SampleAspectRatio { num: 1, den: 1 },
        color: None,
        frame_bytes: None,
        alpha: StreamAlpha::Unknown,
        language: track.language.clone(),
        title: track.title.clone(),
    })
}

/// The speakers of a track's decoded planes.
///
/// PCM planes keep the container's order. Decoders of compressed audio deliver `FFmpeg`'s native
/// channel order (the WAVE mask order), so a declared layout is put in that order, and a track
/// that declares none takes its codec's layout for the channel count.
fn decoded_speakers(audio: &AudioTrack, channels: usize) -> Option<SpeakerLayout> {
    if matches!(audio.codec, AudioCodec::Pcm(_)) {
        return audio
            .speakers
            .or_else(|| SpeakerLayout::default_for(channels));
    }
    if let Some(declared) = audio.speakers {
        let mut speakers = declared.speakers().to_vec();
        speakers.sort_by_key(|speaker| speaker.ffmpeg_channel());
        return SpeakerLayout::new(&speakers);
    }
    let codec_layout = match audio.codec {
        AudioCodec::Aac => crate::aac::layout(&audio.codec_private, channels),
        AudioCodec::Flac => flac_layout(&audio.codec_private, channels),
        AudioCodec::Opus | AudioCodec::Vorbis => vorbis_family_layout(channels),
        _ => None,
    };
    codec_layout.or_else(|| SpeakerLayout::default_for(channels))
}

fn flac_layout(codec_private: &[u8], channels: usize) -> Option<SpeakerLayout> {
    let count = u32::try_from(channels).ok()?;
    alpha2_container::flac_description_speakers(codec_private, count).or_else(|| {
        SpeakerLayout::new(&alpha2_container::codec_speakers(
            Some("flac"),
            None,
            count,
            None,
        )?)
    })
}

/// The layouts Vorbis defines by channel count (Opus mapping family 1 shares them), in native
/// order.
fn vorbis_family_layout(channels: usize) -> Option<SpeakerLayout> {
    use Speaker::{
        BackCenter, BackLeft, BackRight, FrontCenter, FrontLeft, FrontRight, LowFrequency,
        SideLeft, SideRight,
    };
    let speakers: &[Speaker] = match channels {
        1 => &[FrontCenter],
        2 => &[FrontLeft, FrontRight],
        3 => &[FrontLeft, FrontRight, FrontCenter],
        4 => &[FrontLeft, FrontRight, BackLeft, BackRight],
        5 => &[FrontLeft, FrontRight, FrontCenter, BackLeft, BackRight],
        6 => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
        ],
        7 => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackCenter,
            SideLeft,
            SideRight,
        ],
        8 => &[
            FrontLeft,
            FrontRight,
            FrontCenter,
            LowFrequency,
            BackLeft,
            BackRight,
            SideLeft,
            SideRight,
        ],
        _ => return None,
    };
    SpeakerLayout::new(speakers)
}

impl AudioStream {
    /// Opens audio track `stream` (an ordinal over the file's audio tracks in container order;
    /// `None` is the default track) of the file at `path`, delivered at `project_rate`.
    ///
    /// # Errors
    /// [`DecodeError::Unsupported`] for a container this layer does not read, a missing track,
    /// or a track no session reads; read failures.
    pub fn open_file(
        path: &std::path::Path,
        backends: Arc<dyn AudioBackends>,
        project_rate: u32,
        stream: Option<u32>,
        policy: DecodePolicy,
    ) -> Result<Self, DecodeError> {
        let reader = alpha2_container::open(path)?;
        let tracks = reader.tracks();
        let index = match stream {
            None => alpha2_container::default_track(tracks, TrackKind::Audio),
            Some(ordinal) => tracks
                .iter()
                .enumerate()
                .filter(|(_, track)| track.kind == TrackKind::Audio)
                .nth(usize::try_from(ordinal).unwrap_or(usize::MAX))
                .map(|(index, _)| index),
        }
        .ok_or_else(|| {
            DecodeError::Unsupported(match stream {
                Some(ordinal) => format!("the file has no audio stream {ordinal}"),
                None => "the file has no audio stream".into(),
            })
        })?;
        Self::open(reader, index, backends, project_rate, policy)
    }

    /// Opens track `index` of `reader`, delivered at `project_rate`.
    ///
    /// # Errors
    /// [`DecodeError::Unsupported`] for a track that is not audio or that no session reads;
    /// [`DecodeError::OutOfRange`] for a zero rate.
    pub fn open(
        mut reader: Box<dyn ContainerReader>,
        index: usize,
        backends: Arc<dyn AudioBackends>,
        project_rate: u32,
        policy: DecodePolicy,
    ) -> Result<Self, DecodeError> {
        if project_rate == 0 {
            return Err(DecodeError::OutOfRange);
        }
        let mut track =
            reader.tracks().get(index).cloned().ok_or_else(|| {
                DecodeError::Unsupported(format!("the file has no track {index}"))
            })?;
        let mut coding = Coding::of(track.clone(), 0, project_rate)?;
        let mut backend = backends.open(&coding.track)?;
        let mut audio = coding.described.clone();
        let places = audio_places(reader.as_mut(), &track, &audio)?;
        reader.seek(track.id, i64::MIN)?;
        if coding.may_pair && decodes_to_a_pair(reader.as_mut(), backend.as_mut(), track.id)? {
            open_as_pair(&mut track, &mut audio);
            coding.speakers = SpeakerLayout::STEREO;
        } else {
            track.audio.clone_from(&coding.track.audio);
        }
        let speakers = widest_speakers(reader.as_mut(), &coding, project_rate);
        let channels = speakers.channels();
        let parts = match reader.descriptions(track.id).len() {
            0 | 1 => Parts::One,
            _ if reader.parts_stand_alone(track.id) => Parts::StandAlone,
            _ => Parts::Continue,
        };
        let time_base = (1, i64::from(track.timescale.max(1)));
        let mut recovery = Recovery::new((1, i32::try_from(track.timescale).unwrap_or(i32::MAX)));
        recovery.policy = policy;
        // Every audio stream of the file, as the desktop decoder lists them.
        let listed = reader.tracks().to_vec();
        let info = listed
            .iter()
            .enumerate()
            .filter_map(|(at, listed)| {
                let (listed, channels) = if at == index {
                    (&track, u32::try_from(channels).ok())
                } else {
                    (
                        listed,
                        widest_sound(reader.as_mut(), listed).map(|audio| audio.channels),
                    )
                };
                let info = audio_stream_info(at, listed)?;
                Some(StreamInfo { channels, ..info })
            })
            .collect();
        Ok(Self {
            reader,
            backend,
            project_rate,
            block_frames: BLOCK_FRAMES,
            channels,
            speakers,
            timeline: SourceTimeline::new(project_rate, channels, None),
            pending: vec![VecDeque::new(); channels],
            next_sample: None,
            last_end: None,
            input: Input::Open,
            pending_packet: None,
            ahead: VecDeque::new(),
            submitted: HashMap::new(),
            parts,
            placed_part: None,
            carried_skip: 0,
            stretches: (parts == Parts::One && places.is_uneven())
                .then(|| Stretches::new(time_base)),
            drift: Drift::new(time_base),
            places,
            recovery,
            damaged: false,
            info,
            track,
            backends,
            coding,
            next_coding: None,
            refused: None,
            fed: false,
        })
    }

    /// The track decoded.
    #[must_use]
    pub const fn track(&self) -> &TrackInfo {
        &self.track
    }

    /// The speaker order of every block.
    #[must_use]
    pub const fn speakers(&self) -> SpeakerLayout {
        self.speakers
    }

    /// Gaps and overlaps recorded so far.
    #[must_use]
    pub const fn recovery(&self) -> &Recovery {
        &self.recovery
    }

    /// Selects strict failure or bounded, reported recovery.
    pub fn set_decode_policy(&mut self, policy: DecodePolicy) {
        self.recovery.policy = policy;
    }

    /// Sets the most samples a block holds, 1024 at first; zero counts as one.
    pub fn set_block_frames(&mut self, frames: usize) {
        self.block_frames = frames.max(1);
    }

    /// Hands each gap, overlap and damaged packet to `reporter` as it is met.
    pub fn set_decode_reporter(
        &mut self,
        reporter: impl Fn(DecodeDiagnostic) + Send + Sync + 'static,
    ) {
        self.recovery.reporter = Some(Box::new(reporter));
    }

    /// The next block at the project rate, of up to [`Self::set_block_frames`] samples, or
    /// `None` at the end.
    ///
    /// # Errors
    /// Cancellation, a spent work budget, or a decoder failure.
    pub fn next_block(&mut self, cancel: &CancelToken) -> Result<Option<AudioBlock>, DecodeError> {
        self.fill(self.block_frames, cancel)?;
        let frames = self.pending[0].len().min(self.block_frames);
        if frames == 0 {
            self.recovery.past_cut()?;
            return Ok(None);
        }
        #[cfg(any(test, feature = "test-hooks"))]
        std::thread::sleep(std::time::Duration::from_nanos(
            INJECT_DECODE_DELAY_MS_PER_SECOND
                .load(std::sync::atomic::Ordering::Relaxed)
                .saturating_mul(1_000_000)
                .saturating_mul(u64::try_from(frames).unwrap_or(u64::MAX))
                / u64::from(self.project_rate),
        ));
        let start_sample = self.next_sample.unwrap_or(0);
        let channels = self
            .pending
            .iter_mut()
            .map(|plane| plane.drain(..frames).collect())
            .collect();
        let end = start_sample + i64::try_from(frames).unwrap_or(0);
        self.next_sample = Some(end);
        self.last_end = Some(end);
        Ok(Some(AudioBlock {
            start_sample,
            sample_rate: self.project_rate,
            speakers: self.speakers,
            channels,
        }))
    }

    /// The block holding `time`'s sample, starting at that sample, or at the stream's first
    /// sample for an earlier time.
    ///
    /// # Errors
    /// [`DecodeError::OutOfRange`] past the end; otherwise as [`Self::next_block`].
    pub fn seek(
        &mut self,
        time: MediaTime,
        cancel: &CancelToken,
    ) -> Result<AudioBlock, DecodeError> {
        let target = (i128::from(time.ticks()) * i128::from(self.project_rate))
            .div_euclid(i128::from(TICKS_PER_SECOND));
        let target = i64::try_from(target).unwrap_or(i64::MAX);
        self.position(target, time)?;
        self.next_block(cancel)?.ok_or(DecodeError::OutOfRange)
    }

    fn position(&mut self, target: i64, time: MediaTime) -> Result<(), DecodeError> {
        let reach = self.places.seek_reach(time).ticks();
        let reached = |preroll: MediaTime| MediaTime::from_ticks(preroll.ticks() + reach);
        let preroll = reached(self.coding.preroll);
        let mut landed = self.seek_reader(time, preroll)?;
        if let Some(coding) = landed
            .as_ref()
            .and_then(|packet| self.other_coding(packet.description).transpose())
            .transpose()?
            && reached(coding.preroll) > preroll
        {
            landed = self.seek_reader(time, reached(coding.preroll))?;
        }
        self.restart(Some(target))?;
        if let Some(packet) = &landed {
            self.read_ahead(packet, self.units(time));
        }
        self.pending_packet = landed;
        Ok(())
    }

    fn seek_reader(
        &mut self,
        time: MediaTime,
        preroll: MediaTime,
    ) -> Result<Option<Packet>, DecodeError> {
        let from = MediaTime::from_ticks(time.ticks().saturating_sub(preroll.ticks()));
        self.reader.seek(self.track.id, self.units(from))?;
        Ok(packet_or_end(self.reader.as_mut(), self.track.id)?)
    }

    fn units(&self, time: MediaTime) -> i64 {
        let units = i128::from(time.ticks()) * i128::from(self.track.timescale.max(1))
            / i128::from(TICKS_PER_SECOND);
        i64::try_from(units).unwrap_or(i64::MIN)
    }

    fn read_ahead(&mut self, landed: &Packet, target: i64) {
        if landed.description != 0 {
            return;
        }
        self.places.push(landed.pts, &landed.data);
        while self.places.reads_to(target) {
            let read = self.reader.next_packet(self.track.id);
            let goes_on = match &read {
                Ok(Some(packet)) if packet.description == 0 => {
                    self.places.push(packet.pts, &packet.data);
                    true
                }
                _ => false,
            };
            self.ahead.push_back(read);
            if !goes_on {
                break;
            }
        }
    }

    fn next_packet(&mut self) -> Result<Option<Packet>, DecodeError> {
        let read = self
            .ahead
            .pop_front()
            .unwrap_or_else(|| self.reader.next_packet(self.track.id));
        match read {
            Err(DemuxError::Truncated { at, .. }) => {
                let end = cut_end(self.reader.as_mut());
                self.recovery.cut_off(at, end).map(|()| None)
            }
            other => Ok(other?),
        }
    }

    fn other_coding(&mut self, index: u32) -> Result<Option<Coding>, DecodeError> {
        if index == self.coding.description {
            return Ok(None);
        }
        let track = self.reader.description(self.track.id, index)?;
        if track.audio.as_ref() == Some(&self.coding.described) && self.parts != Parts::StandAlone {
            self.coding.description = index;
            return Ok(None);
        }
        Coding::of(track, index, self.project_rate).map(Some)
    }

    fn join(&mut self) {
        let opened = match self.next_coding.take() {
            Some(Ok(coding)) => self
                .backends
                .open(&coding.track)
                .map(|backend| (coding, backend))
                .map_err(DecodeError::from),
            Some(Err(error)) => Err(error),
            None => return,
        }
        .map_err(|error| self.refusal_of_the_part(error));
        match opened {
            Ok((coding, backend)) => {
                self.backend = backend;
                self.coding = coding;
                self.submitted.clear();
                self.fed = false;
                self.input = Input::Open;
            }
            Err(error) => {
                self.refused = Some(error);
                self.input = Input::Drained;
            }
        }
    }

    fn refusal_of_the_part(&self, error: DecodeError) -> DecodeError {
        match (error, &self.pending_packet) {
            (DecodeError::Unsupported(reason), Some(packet)) => {
                let start = crate::video_stream::to_media_time(packet.pts, self.track.timescale);
                let (milliseconds, second) = (start.ticks() / (TICKS_PER_SECOND / 1_000), 1_000);
                DecodeError::Unsupported(format!(
                    "the sound from {}.{:03} s on: {reason}",
                    milliseconds / second,
                    milliseconds % second
                ))
            }
            (error, _) => error,
        }
    }

    fn restart(&mut self, first: Option<i64>) -> Result<(), DecodeError> {
        self.backend.flush()?;
        self.timeline.restart(self.channels, first);
        self.pending.iter_mut().for_each(VecDeque::clear);
        self.next_sample = None;
        self.input = Input::Open;
        self.pending_packet = None;
        self.ahead.clear();
        self.places.restart();
        if let Some(stretches) = &mut self.stretches {
            stretches.restart();
        }
        self.drift.restart();
        self.next_coding = None;
        self.refused = None;
        self.fed = false;
        self.submitted.clear();
        self.placed_part = None;
        self.carried_skip = 0;
        self.damaged = false;
        self.recovery.reset_progress();
        Ok(())
    }

    /// Decodes until `frames` samples are pending or the stream ends.
    fn fill(&mut self, frames: usize, cancel: &CancelToken) -> Result<(), DecodeError> {
        let mut budget = WorkBudget::new();
        loop {
            let held = self.pending[0].len();
            if held >= frames {
                return Ok(());
            }
            budget.step(cancel)?;
            if let Some((start, _)) = self.timeline.produce(&mut self.pending, frames - held) {
                if held == 0 {
                    self.next_sample = Some(start);
                }
                budget.progressed();
                continue;
            }
            if self.input == Input::Drained {
                if std::mem::take(&mut self.damaged) {
                    self.recovery.damaged_tail("audio")?;
                }
                if let Some(last) = self.stretches.as_mut().and_then(Stretches::finish) {
                    self.put(last)?;
                    continue;
                }
                if self.timeline.finished() {
                    return match self.refused.clone() {
                        Some(error) if held == 0 => Err(error),
                        _ => Ok(()),
                    };
                }
                self.timeline.finish();
                continue;
            }
            if self.step()? {
                budget.advanced();
            }
        }
    }

    /// One receive, or one packet in; `true` when a packet was read or accepted.
    fn step(&mut self) -> Result<bool, DecodeError> {
        let received = match self.backend.receive(self.input != Input::Open) {
            Err(BackendError::Corrupt(reason)) => {
                if self.input == Input::Full {
                    self.input = Input::Open;
                }
                return self.corrupt("audio receive", None, reason).map(|()| false);
            }
            received => received?,
        };
        match received {
            AudioPoll::Chunk(chunk) => {
                if self.input == Input::Full {
                    self.input = Input::Open;
                }
                return self.place(chunk).map(|()| false);
            }
            AudioPoll::Drained if self.input == Input::DrainingToJoin => {
                self.join();
                return Ok(false);
            }
            AudioPoll::Drained => {
                self.input = Input::Drained;
                return Ok(false);
            }
            AudioPoll::Pending => {}
        }
        if matches!(
            self.input,
            Input::DrainingToJoin | Input::Ended | Input::Drained
        ) {
            return Ok(false);
        }
        let mut advanced = false;
        if self.pending_packet.is_none() {
            if let Some(packet) = self.next_packet()? {
                self.pending_packet = Some(packet);
                advanced = true;
            } else {
                self.backend.finish_input()?;
                self.input = Input::Ended;
                return Ok(false);
            }
        }
        let Some(description) = self
            .pending_packet
            .as_ref()
            .map(|packet| packet.description)
        else {
            return Ok(advanced);
        };
        if let Some(coding) = self.other_coding(description).transpose() {
            self.next_coding = Some(coding);
            if self.fed {
                self.backend.finish_input()?;
                self.input = Input::DrainingToJoin;
            } else {
                self.join();
            }
            return Ok(advanced);
        }
        let Some(packet) = self.pending_packet.as_ref() else {
            return Ok(advanced);
        };
        match self.backend.submit(packet) {
            Ok(Submit::Accepted) => {
                self.submitted
                    .entry(packet.pts)
                    .or_default()
                    .push_back(Submitted {
                        hidden: packet.hidden,
                        part: packet.description,
                        discard: packet.discard,
                    });
                self.pending_packet = None;
                self.fed = true;
                self.input = Input::Open;
                advanced = true;
                if self.parts != Parts::One && self.ahead.is_empty() {
                    self.ahead.push_back(self.reader.next_packet(self.track.id));
                }
            }
            Ok(Submit::Busy) => self.input = Input::Full,
            Err(BackendError::Corrupt(reason)) => {
                let pts = packet.pts;
                self.pending_packet = None;
                advanced = true;
                self.corrupt("audio send", Some(pts), reason)?;
            }
            Err(error) => return Err(error.into()),
        }
        Ok(advanced)
    }

    fn corrupt(
        &mut self,
        stage: &'static str,
        pts: Option<i64>,
        reason: String,
    ) -> Result<(), DecodeError> {
        self.damaged = true;
        self.recovery.corrupt_with_detail(stage, pts, Some(reason))
    }

    /// Drops a chunk's skip-samples and places it by its timestamp.
    ///
    /// A chunk whose packet carries no leading skip-samples has its samples before time 0
    /// dropped instead: they are priming the container does not mark on that packet, as on a
    /// packet a seek's pre-roll starts within the priming.
    fn place(&mut self, mut chunk: PcmChunk) -> Result<(), DecodeError> {
        let (planes, speakers) = self.coding.arrange(chunk.planes, chunk.speakers)?;
        chunk.planes = if speakers == self.speakers {
            planes
        } else {
            mix_part(&planes, speakers, self.speakers)
        };
        let length = chunk.planes[0].len();
        let submitted = self.take_submitted(chunk.pts);
        let (front, back) = submitted.map_or((0, 0), |packet| packet.discard);
        if submitted.is_some_and(|packet| packet.hidden) {
            self.carried_skip = usize::try_from(front)
                .unwrap_or(usize::MAX)
                .saturating_add(std::mem::take(&mut self.carried_skip))
                .saturating_sub(length);
            return Ok(());
        }
        let rate = chunk.sample_rate;
        let timescale = i64::from(self.track.timescale.max(1));
        let Some(scaled) = self
            .nearest_sample(chunk.pts, rate)
            .filter(|_| audio_timestamp_in_range(chunk.pts, 1, timescale))
        else {
            self.damaged = true;
            return self.recovery.corrupt("audio timestamp", Some(chunk.pts));
        };
        self.recovery.progress(Some(chunk.pts))?;
        let before_zero = if front == 0 {
            let start = if self.stretches.is_some() {
                scaled
            } else {
                self.source_start(scaled, length, rate, chunk.pts)
            };
            usize::try_from(start.saturating_neg().max(0)).unwrap_or(usize::MAX)
        } else {
            0
        };
        // Skip-samples longer than their packet go on into the next ones, as `FFmpeg` skips them.
        let front = usize::try_from(front)
            .unwrap_or(usize::MAX)
            .saturating_add(std::mem::take(&mut self.carried_skip))
            .max(before_zero);
        self.carried_skip = front.saturating_sub(length);
        let front = front.min(length);
        let back = usize::try_from(back)
            .unwrap_or(usize::MAX)
            .min(length - front);
        for plane in &mut chunk.planes {
            plane.truncate(length - back);
            plane.drain(..front);
        }
        if chunk.planes[0].is_empty() {
            return Ok(());
        }
        let cut = i64::try_from(front).unwrap_or(i64::MAX);
        if let Some(stretches) = &mut self.stretches {
            let complete = stretches.push(TimedSound {
                time: chunk.pts,
                cut,
                rate,
                planes: chunk.planes,
                after_damage: std::mem::take(&mut self.damaged),
            });
            return complete.map_or(Ok(()), |sound| self.put(sound));
        }
        let part = submitted.map_or(self.coding.description, |packet| packet.part);
        self.place_counted(chunk, scaled.saturating_add(cut), part)
    }

    fn place_counted(
        &mut self,
        mut chunk: PcmChunk,
        mut at: i64,
        part: u32,
    ) -> Result<(), DecodeError> {
        let rate = chunk.sample_rate;
        let frames = i64::try_from(chunk.planes[0].len()).unwrap_or(i64::MAX);
        let starts_a_part = self
            .placed_part
            .replace(part)
            .is_some_and(|last| last != part);
        let expected = self.timeline.expected(rate);
        let counted = expected.filter(|expected| {
            !starts_a_part && continues(at, *expected, frames, rate, self.unit_samples(rate))
        });
        if let Some(expected) = counted {
            let length = chunk.planes[0].len();
            let by = self.drift.due(chunk.pts, at - expected, length, rate);
            if by != 0
                && let Some(planes) = shifted(&chunk.planes, by, rate)
            {
                chunk.planes = planes;
            }
        } else {
            self.drift.restart();
        }
        match expected {
            None => at = self.placed(at, frames, rate, chunk.pts),
            Some(expected) if starts_a_part => {
                if at.abs_diff(expected) <= self.unit_samples(rate).unsigned_abs() {
                    at = expected;
                }
            }
            Some(_) => at = counted.unwrap_or(at),
        }
        at = self.meet(rate, at, &mut chunk.planes)?;
        if chunk.planes[0].is_empty() {
            return Ok(());
        }
        if let Some(end) = self.end_of_part(part, rate) {
            let kept = usize::try_from(end.saturating_sub(at)).unwrap_or(0);
            for plane in &mut chunk.planes {
                plane.truncate(kept);
            }
        }
        self.damaged = false;
        self.timeline.place(rate, at, chunk.planes)
    }

    fn put(&mut self, sound: PlacedSound) -> Result<(), DecodeError> {
        let PlacedSound {
            at,
            rate,
            mut planes,
            after_damage,
        } = sound;
        let damaged = std::mem::replace(&mut self.damaged, after_damage);
        let met = self.meet(rate, at, &mut planes);
        self.damaged = damaged;
        let at = met?;
        if planes[0].is_empty() {
            return Ok(());
        }
        self.timeline.place(rate, at, planes)
    }

    fn meet(&mut self, rate: u32, at: i64, planes: &mut [Vec<f32>]) -> Result<i64, DecodeError> {
        let Some(expected) = self.timeline.expected(rate) else {
            return Ok(at);
        };
        let output = |sample| self.timeline.output_at(rate, sample);
        if at < expected {
            let overlap = usize::try_from(expected.saturating_sub(at)).unwrap_or(usize::MAX);
            let dropped = overlap.min(planes[0].len());
            let end = at.saturating_add(i64::try_from(dropped).unwrap_or(i64::MAX));
            self.recovery
                .timestamp_overlap(output(at), output(end), self.project_rate);
            for plane in planes {
                plane.drain(..dropped);
            }
            return Ok(end);
        }
        if at > expected && self.damaged {
            self.recovery.audio_gap(
                output(expected),
                output(at),
                self.project_rate,
                "corrupt input",
            )?;
        } else if at > expected {
            self.recovery
                .timestamp_gap(output(expected), output(at), self.project_rate);
        }
        Ok(at)
    }

    fn end_of_part(&self, part: u32, rate: u32) -> Option<i64> {
        let next = self.following_packet()?;
        (next.description != part && self.parts != Parts::StandAlone)
            .then(|| self.nearest_sample(next.pts, rate))
            .flatten()
    }

    fn nearest_sample(&self, pts: i64, rate: u32) -> Option<i64> {
        let timescale = i128::from(self.track.timescale.max(1));
        let doubled = 2 * i128::from(pts) * i128::from(rate);
        let half_up = doubled.signum() * timescale;
        i64::try_from((doubled + half_up) / (2 * timescale)).ok()
    }

    fn following_packet(&self) -> Option<&Packet> {
        self.pending_packet
            .as_ref()
            .or_else(|| match self.ahead.front() {
                Some(Ok(next)) => next.as_ref(),
                _ => None,
            })
    }

    fn take_submitted(&mut self, pts: i64) -> Option<Submitted> {
        let queue = self.submitted.get_mut(&pts)?;
        let submitted = queue.pop_front();
        if queue.is_empty() {
            self.submitted.remove(&pts);
        }
        submitted
    }

    fn placed(&self, at: i64, frames: i64, rate: u32, pts: i64) -> i64 {
        if self.coding.description == 0 && self.coding.described.sample_rate == rate {
            self.places.place(at, frames, pts)
        } else {
            at
        }
    }

    fn unit_samples(&self, rate: u32) -> i64 {
        i64::try_from(u64::from(rate).div_ceil(u64::from(self.track.timescale.max(1))))
            .unwrap_or(i64::MAX)
    }

    /// Where a `length`-sample chunk whose timestamp says `scaled` starts before any skip, as
    /// [`Self::place`] would put it.
    fn source_start(&self, scaled: i64, length: usize, rate: u32, pts: i64) -> i64 {
        let frames = i64::try_from(length).unwrap_or(i64::MAX);
        match self.timeline.expected(rate) {
            None => self.placed(scaled, frames, rate, pts),
            Some(expected)
                if continues(scaled, expected, frames, rate, self.unit_samples(rate)) =>
            {
                expected
            }
            Some(_) => scaled,
        }
    }
}

impl Decoder for AudioStream {
    fn streams(&self) -> &[StreamInfo] {
        &self.info
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        let Some(end) = self.last_end else {
            self.reader.seek(self.track.id, i64::MIN)?;
            return self.restart(None);
        };
        let ticks =
            i128::from(end) * i128::from(TICKS_PER_SECOND) / i128::from(self.project_rate.max(1));
        let time = MediaTime::from_ticks(i64::try_from(ticks).unwrap_or(i64::MAX));
        self.position(end, time)
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        let block = AudioStream::seek(self, request.time, cancel)?;
        Ok(DecodeResult {
            request,
            event: DecodeEvent::Audio(block),
        })
    }

    fn decode_next(&mut self, cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        Ok(match self.next_block(cancel)? {
            Some(block) => DecodeEvent::Audio(block),
            None => DecodeEvent::EndOfStream,
        })
    }

    fn cut_end(&self) -> Option<MediaTime> {
        self.recovery.cut_end()
    }
}

impl AudioStream {
    /// Channels of every block this stream returns.
    #[must_use]
    pub const fn channels(&self) -> usize {
        self.channels
    }
}

#[cfg(test)]
#[path = "audio_stream_tests.rs"]
mod tests;
