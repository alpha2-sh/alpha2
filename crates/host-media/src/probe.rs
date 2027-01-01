//! A file's fingerprint and media facts, read from its container and parameter sets alone.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use alpha2_assets::{AudioStreamFacts, FrameRateEvidence};
use alpha2_container::{
    AudioCodec, ContainerReader, DemuxError, Source, TrackInfo, TrackKind, VideoCodec, VideoTrack,
};
use alpha2_media::stills::still_format;
use alpha2_media::{CancelToken, ColorMetadata, DecodeError, SampleAspectRatio, StreamAlpha};
use alpha2_model::{AudioStreamShape, MediaFingerprint, StreamTopology, VideoStreamShape};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::audio_stream::widest_sound;
use crate::ends::reader_ends;
use crate::stills::probe_still_file;
use crate::video_stream::{declared_alpha, packet_or_end, scan_clock, to_media_time};
use crate::watched::Watched;
use alpha2_container::parameter_sets::{ParameterSetCodec, SequenceFacts, sequence_facts};

/// What a probe found in one file.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaProbe {
    /// The evidence a project records of the file.
    pub fingerprint: MediaFingerprint,
    /// What the file holds.
    pub kind: ProbedKind,
    /// Whether the fingerprint has an audio stream.
    pub has_audio: bool,
    /// Every track in container order; a still has one video track.
    pub tracks: Vec<TrackFacts>,
    /// The audio tracks in container order, as an asset catalog lists them.
    pub audio_streams: Vec<AudioStreamFacts>,
}

impl MediaProbe {
    /// The video track a source reads: the first one flagged as a default, else the first.
    #[must_use]
    pub fn default_video(&self) -> Option<&TrackFacts> {
        let mut pictures = self.tracks.iter().filter(|track| track.video.is_some());
        pictures
            .clone()
            .find(|track| track.default)
            .or_else(|| pictures.next())
    }
}

/// What a file is checked by: a file without pictures or sound has empty `streams`.
#[derive(Clone, Debug, PartialEq)]
pub struct FileEvidence {
    /// The evidence a project records of the file.
    pub fingerprint: MediaFingerprint,
    /// Whether the picture a source reads has transparency.
    pub alpha: bool,
    /// The audio tracks in container order, as an asset catalog lists them.
    pub audio_streams: Vec<AudioStreamFacts>,
    /// The file ends before the media it declares.
    pub cut_short: bool,
}

#[derive(Debug)]
struct Measured {
    kind: Option<ProbedKind>,
    tracks: Vec<TrackFacts>,
    evidence: FileEvidence,
}

impl Measured {
    fn media(self) -> Result<MediaProbe, ProbeError> {
        let FileEvidence {
            fingerprint,
            audio_streams,
            alpha: _,
            cut_short: _,
        } = self.evidence;
        Ok(MediaProbe {
            kind: self.kind.ok_or_else(|| {
                ProbeError::Unsupported("the file has no video or audio track".into())
            })?,
            has_audio: fingerprint
                .streams
                .as_ref()
                .is_some_and(|streams| streams.audio.is_some()),
            fingerprint,
            tracks: self.tracks,
            audio_streams,
        })
    }
}

/// What a probed file holds, by the project's media kinds.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbedKind {
    /// A video track, with or without sound.
    Video,
    /// Sound only.
    Audio,
    /// A still picture.
    Image,
}

/// What a track's container entry and parameter sets state.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackFacts {
    /// What the track carries.
    pub kind: TrackFactsKind,
    /// The codec, by the name the desktop host's catalog gives it.
    pub codec: String,
    /// The track's own presentation duration, when the container states one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ticks: Option<i64>,
    /// Where the track's last packet ends on the file's timeline, when it could be measured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ticks: Option<i64>,
    /// The language tag, when tagged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// The track's name, when tagged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Whether the container flags it as a default track.
    pub default: bool,
    /// The picture facts of a video track.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<VideoFacts>,
    /// The sound facts of an audio track.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioFacts>,
}

/// What a track carries.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackFactsKind {
    /// Pictures.
    Video,
    /// Sound.
    Audio,
    /// Anything else (subtitles, timecode, metadata).
    Other,
}

/// A video track's picture facts.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoFacts {
    /// Coded width in pixels.
    pub coded_width: u32,
    /// Coded height in pixels.
    pub coded_height: u32,
    /// Clockwise rotation in degrees (0, 90, 180 or 270), applied after the mirror.
    pub rotation: u32,
    /// Whether the stored picture is mirrored left to right before it turns.
    pub mirror: bool,
    /// The pixel aspect ratio the container declares, else the bitstream's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_aspect_ratio: Option<Ratio>,
    /// Luma bits per sample, where the parameter sets state it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bit_depth: Option<u32>,
    /// The color the container declares, else the bitstream's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorMetadata>,
    /// The frame rate the container states, absent for variable-rate media.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nominal_frame_rate: Option<FrameRate>,
    /// Whether the track is known to carry alpha.
    pub alpha: bool,
}

/// An audio track's sound facts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioFacts {
    /// Samples per second.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u32,
    /// Bits per coded sample, when the container states it or the codec fixes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bits_per_sample: Option<u16>,
}

/// A ratio of two positive integers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Ratio {
    /// Numerator.
    pub num: u32,
    /// Denominator.
    pub den: u32,
}

/// Why a file could not be probed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProbeError {
    /// Nothing is at the path.
    Missing,
    /// The file could not be read, or its data breaks its format's rules.
    Unreadable(String),
    /// A format this layer does not read, with the reason.
    Unsupported(String),
    /// The cancel token was set.
    Cancelled,
}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => write!(formatter, "the file is missing"),
            Self::Unreadable(reason) | Self::Unsupported(reason) => write!(formatter, "{reason}"),
            Self::Cancelled => write!(formatter, "the probe was cancelled"),
        }
    }
}

impl std::error::Error for ProbeError {}

impl From<DemuxError> for ProbeError {
    fn from(error: DemuxError) -> Self {
        match error {
            DemuxError::Unsupported(reason) => Self::Unsupported(reason),
            error => Self::Unreadable(error.to_string()),
        }
    }
}

const HASH_BLOCK_BYTES: usize = 1 << 20;
const SNIFF_BYTES: u64 = 4096;

/// Probes the file at `path`: its fingerprint by the rules every host records, with a SHA-256
/// of every byte when `hash`, and what its container and parameter sets state.
///
/// # Errors
/// [`ProbeError::Missing`] when nothing is at `path`, [`ProbeError::Unsupported`] for a format
/// this layer does not read, [`ProbeError::Unreadable`] for read failures and damaged data, and
/// [`ProbeError::Cancelled`] once `cancel` is set.
pub fn probe_file(path: &Path, hash: bool, cancel: &CancelToken) -> Result<MediaProbe, ProbeError> {
    measure_file(path, hash, cancel).and_then(Measured::media)
}

/// The evidence of the file at `path`, as [`probe_file`] finds it, also of a file without pictures
/// or sound that alpha2 reads.
///
/// # Errors
/// As [`probe_file`].
pub fn file_evidence(
    path: &Path,
    hash: bool,
    cancel: &CancelToken,
) -> Result<FileEvidence, ProbeError> {
    measure_file(path, hash, cancel).map(|measured| measured.evidence)
}

fn measure_file(path: &Path, hash: bool, cancel: &CancelToken) -> Result<Measured, ProbeError> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata,
        Ok(_) => return Err(ProbeError::Unreadable("the path is not a file".into())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(ProbeError::Missing);
        }
        Err(error) => return Err(unreadable(&error)),
    };
    let mut file = File::open(path).map_err(|error| unreadable(&error))?;
    let mut head = Vec::new();
    (&mut file)
        .take(SNIFF_BYTES)
        .read_to_end(&mut head)
        .map_err(|error| unreadable(&error))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|error| unreadable(&error))?;
    let mut probe = probe_source(file, still_format(&head).is_some(), cancel)?;
    let fingerprint = &mut probe.evidence.fingerprint;
    fingerprint.byte_length = Some(metadata.len());
    fingerprint.modified_ms = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .and_then(|since| i64::try_from(since.as_millis()).ok());
    if hash {
        fingerprint.content_sha256 = Some(sha256(path, cancel)?);
    }
    Ok(probe)
}

/// The displayed shape of a file whose pictures have no alpha.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpaquePicture {
    /// Picture size, after its orientation.
    pub size: (u32, u32),
    /// Width to height of one pixel, after the picture's orientation.
    pub pixel_aspect: (u32, u32),
}

/// What the headers of the file at `path` say of its pictures: their shape when they are certainly
/// opaque, else `None`, as for a file that cannot be read. Reads no packet.
#[must_use]
pub fn opaque_picture(path: &Path, cancel: &CancelToken) -> Option<OpaquePicture> {
    let mut file = File::open(path).ok()?;
    let mut head = Vec::new();
    (&mut file).take(SNIFF_BYTES).read_to_end(&mut head).ok()?;
    if still_format(&head).is_some() {
        let info = probe_still_file(&mut file).ok()?;
        return (info.alpha == StreamAlpha::Opaque).then(|| OpaquePicture {
            size: info.orientation.displayed_size(info.width, info.height),
            pixel_aspect: (1, 1),
        });
    }
    drop(file);
    let (source, failure) = Watched::new(File::open(path).ok()?, cancel);
    let reader = alpha2_container::open_source(Box::new(source)).ok()?;
    if failure.take().is_some() {
        return None;
    }
    let video = reader.tracks()[reader.default_video()?].video.as_ref()?;
    if declared_alpha(video) != StreamAlpha::Opaque {
        return None;
    }
    let sequence = sequence_of(video);
    let (width, height) = visible_size(video, sequence.as_ref());
    let aspect = sample_aspect_ratio(video, sequence.as_ref()).unwrap_or_default();
    Some(OpaquePicture {
        size: video.orientation.displayed_size(width, height),
        pixel_aspect: video.orientation.displayed_size(aspect.num, aspect.den),
    })
}

fn probe_source(
    source: impl Source + 'static,
    still: bool,
    cancel: &CancelToken,
) -> Result<Measured, ProbeError> {
    let (mut source, failure) = Watched::new(source, cancel);
    let probed = if still {
        probe_image(&mut source)
    } else {
        alpha2_container::open_source(Box::new(source))
            .map_err(ProbeError::from)
            .and_then(|mut reader| probe_container(reader.as_mut(), cancel))
    };
    if cancel.is_cancelled() {
        return Err(ProbeError::Cancelled);
    }
    match failure.take() {
        Some(error) => Err(unreadable(&error)),
        None => probed,
    }
}

/// The SHA-256 of every byte of the file at `path`, as 64 lowercase hexadecimal digits.
///
/// # Errors
/// [`ProbeError::Unreadable`] for a read failure, [`ProbeError::Cancelled`] once `cancel` is set.
pub fn sha256(path: &Path, cancel: &CancelToken) -> Result<String, ProbeError> {
    let mut file = File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => ProbeError::Missing,
        _ => unreadable(&error),
    })?;
    let mut hasher = Sha256::new();
    let mut block = vec![0; HASH_BLOCK_BYTES];
    loop {
        if cancel.is_cancelled() {
            return Err(ProbeError::Cancelled);
        }
        let read = match file.read(&mut block) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(unreadable(&error)),
        };
        hasher.update(&block[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            use std::fmt::Write;
            let _ = write!(hex, "{byte:02x}");
            hex
        }))
}

fn unreadable(error: &std::io::Error) -> ProbeError {
    ProbeError::Unreadable(format!("cannot read the file: {error}"))
}

fn probe_image(file: &mut (impl Read + Seek)) -> Result<Measured, ProbeError> {
    let info = probe_still_file(file).map_err(|error| match error {
        DecodeError::Unsupported(reason) => ProbeError::Unsupported(reason),
        error => ProbeError::Unreadable(error.to_string()),
    })?;
    let (width, height) = info.orientation.displayed_size(info.width, info.height);
    Ok(Measured {
        kind: Some(ProbedKind::Image),
        tracks: vec![TrackFacts {
            kind: TrackFactsKind::Video,
            codec: info.format.as_str().to_ascii_lowercase(),
            duration_ticks: None,
            end_ticks: None,
            language: None,
            title: None,
            default: true,
            video: Some(VideoFacts {
                coded_width: info.width,
                coded_height: info.height,
                rotation: info.orientation.rotation.quarter_turns() * 90,
                mirror: info.orientation.mirror,
                sample_aspect_ratio: None,
                bit_depth: None,
                color: None,
                nominal_frame_rate: None,
                alpha: info.alpha.carried().is_some(),
            }),
            audio: None,
        }],
        evidence: FileEvidence {
            alpha: info.alpha.carried().is_some(),
            fingerprint: MediaFingerprint {
                streams: Some(StreamTopology {
                    video: Some(VideoStreamShape::new(width, height, None)),
                    audio: None,
                }),
                ..MediaFingerprint::default()
            },
            audio_streams: Vec::new(),
            cut_short: false,
        },
    })
}

fn probe_container(
    reader: &mut dyn ContainerReader,
    cancel: &CancelToken,
) -> Result<Measured, ProbeError> {
    let mut tracks = reader.tracks().to_vec();
    for track in &mut tracks {
        let channels = widest_sound(reader, track).map(|audio| audio.channels);
        if let (Some(audio), Some(channels)) = (&mut track.audio, channels) {
            audio.channels = channels;
        }
    }
    let video_index = reader.default_video();
    let audio_index = reader.default_audio();
    let mut video_shape = None;
    let mut color = None;
    if let Some(track) = video_index.map(|index| &tracks[index]) {
        let rate = measured_rate(reader, track, cancel)?;
        if let Some(video) = &track.video {
            let sequence = sequence_of(video);
            let (width, height) = visible_size(video, sequence.as_ref());
            let aspect = sample_aspect_ratio(video, sequence.as_ref()).unwrap_or_default();
            let (width, height) = aspect.square_pixel_size(width, height);
            let (width, height) = video.orientation.displayed_size(width, height);
            video_shape = Some(VideoStreamShape::new(width, height, rate));
            color = video.declared_color();
        }
    }
    let audio_shape = audio_index
        .and_then(|index| tracks[index].audio.as_ref())
        .filter(|audio| audio.channels > 0 && audio.sample_rate > 0)
        .map(|audio| AudioStreamShape::new(audio.channels, audio.sample_rate));
    let kind = video_shape
        .as_ref()
        .map(|_| ProbedKind::Video)
        .or_else(|| audio_shape.as_ref().map(|_| ProbedKind::Audio));
    let ends = reader_ends(reader, true)?;
    let fingerprint = MediaFingerprint {
        streams: Some(StreamTopology {
            video: video_shape,
            audio: audio_shape,
        }),
        duration_ticks: ends.file,
        start_ticks: ends.start,
        color,
        ..MediaFingerprint::default()
    };
    let audio_ordinal = audio_index.map(|index| {
        tracks[..index]
            .iter()
            .filter(|track| track.kind == TrackKind::Audio)
            .count()
    });
    let audio_streams = tracks
        .iter()
        .filter(|track| track.kind == TrackKind::Audio)
        .enumerate()
        .map(|(ordinal, track)| {
            let mut facts = AudioStreamFacts::new(
                track.audio.as_ref().map_or(0, |audio| audio.channels),
                Some(ordinal) == audio_ordinal,
            );
            facts.codec = Some(track_codec(track));
            facts.language.clone_from(&track.language);
            facts.title.clone_from(&track.title);
            facts
        })
        .collect();
    let tracks = tracks
        .iter()
        .zip(&ends.tracks)
        .map(|(track, end)| track_facts(track, *end))
        .collect::<Vec<_>>();
    let alpha = video_index
        .and_then(|index| tracks[index].video.as_ref())
        .is_some_and(|video| video.alpha);
    Ok(Measured {
        kind,
        tracks,
        evidence: FileEvidence {
            fingerprint,
            alpha,
            audio_streams,
            cut_short: ends.cut_short,
        },
    })
}

fn measured_rate(
    reader: &mut dyn ContainerReader,
    track: &TrackInfo,
    cancel: &CancelToken,
) -> Result<Option<FrameRate>, ProbeError> {
    reader.seek(track.id, i64::MIN)?;
    let clock = scan_clock(reader, track)?;
    let mut evidence = FrameRateEvidence::new();
    while let Some(packet) = packet_or_end(reader, track.id)? {
        if cancel.is_cancelled() {
            return Err(ProbeError::Cancelled);
        }
        if packet.hidden {
            continue;
        }
        let (time, per_second) =
            clock
                .grid()
                .map_or((packet.pts, i64::from(track.timescale.max(1))), |grid| {
                    let stored = to_media_time(packet.pts, track.timescale);
                    (grid.place(stored).ticks(), TICKS_PER_SECOND)
                });
        #[expect(
            clippy::cast_precision_loss,
            reason = "seconds need far fewer than 52 bits"
        )]
        let seconds = time as f64 / per_second as f64;
        if !evidence.push(seconds) {
            break;
        }
    }
    Ok(evidence.rate())
}

fn sequence_of(video: &VideoTrack) -> Option<SequenceFacts> {
    match video.codec {
        VideoCodec::H264 => sequence_facts(ParameterSetCodec::H264, &video.codec_private),
        VideoCodec::Hevc => sequence_facts(ParameterSetCodec::Hevc, &video.codec_private),
        _ => None,
    }
}

fn visible_size(video: &VideoTrack, sequence: Option<&SequenceFacts>) -> (u32, u32) {
    video.crop.size_of(crate::video_stream::codec_size(
        video,
        sequence.and_then(|facts| facts.crop.visible()),
    ))
}

fn sample_aspect_ratio(
    video: &VideoTrack,
    sequence: Option<&SequenceFacts>,
) -> Option<SampleAspectRatio> {
    video
        .sample_aspect_ratio
        .or_else(|| sequence.and_then(|facts| facts.vui.sample_aspect_ratio))
}

fn track_facts(track: &TrackInfo, end: Option<MediaTime>) -> TrackFacts {
    let video = track.video.as_ref().map(|video| {
        let sequence = sequence_of(video);
        VideoFacts {
            coded_width: video.width,
            coded_height: video.height,
            rotation: video.orientation.rotation.quarter_turns() * 90,
            mirror: video.orientation.mirror,
            sample_aspect_ratio: sample_aspect_ratio(video, sequence.as_ref()).map(|ratio| Ratio {
                num: ratio.num,
                den: ratio.den,
            }),
            bit_depth: video.bit_depth.map(u32::from),
            color: video.declared_color(),
            nominal_frame_rate: video.frame_rate,
            alpha: video.alpha,
        }
    });
    TrackFacts {
        kind: match track.kind {
            TrackKind::Video => TrackFactsKind::Video,
            TrackKind::Audio => TrackFactsKind::Audio,
            TrackKind::Other => TrackFactsKind::Other,
        },
        codec: track_codec(track),
        duration_ticks: track
            .duration
            .map(|duration| to_media_time(duration, track.timescale).ticks()),
        end_ticks: end.map(MediaTime::ticks),
        language: track.language.clone(),
        title: track.title.clone(),
        default: track.default,
        video,
        audio: track.audio.as_ref().map(|audio| AudioFacts {
            sample_rate: audio.sample_rate,
            channels: audio.channels,
            bits_per_sample: audio.bits_per_sample,
        }),
    }
}

fn track_codec(track: &TrackInfo) -> String {
    if let Some(video) = &track.video {
        return crate::video_stream::codec_name(video.codec);
    }
    let Some(audio) = &track.audio else {
        return "unknown".into();
    };
    match audio.codec {
        AudioCodec::Aac => "aac".into(),
        AudioCodec::Mp2 => "mp2".into(),
        AudioCodec::Mp3 => "mp3".into(),
        AudioCodec::Opus => "opus".into(),
        AudioCodec::Vorbis => "vorbis".into(),
        AudioCodec::Flac => "flac".into(),
        AudioCodec::Alac => "alac".into(),
        AudioCodec::Pcm(format) => pcm_name(format),
        AudioCodec::Ac3 => "ac3".into(),
        AudioCodec::Eac3 => "eac3".into(),
        AudioCodec::Dts => "dts".into(),
        AudioCodec::Other(fourcc) => fourcc.to_string(),
    }
}

/// The `FFmpeg` name of a PCM layout (`pcm_s16le`, `pcm_f32be`, `pcm_u8`).
fn pcm_name(format: alpha2_container::PcmFormat) -> String {
    let kind = if format.float {
        'f'
    } else if format.signed {
        's'
    } else {
        'u'
    };
    let endian = match (format.bits, format.big_endian) {
        (8, _) => "",
        (_, true) => "be",
        (_, false) => "le",
    };
    format!("pcm_{kind}{}{endian}", format.bits)
}

#[cfg(test)]
#[path = "probe_tests.rs"]
mod tests;
