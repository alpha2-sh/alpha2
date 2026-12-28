//! Export containers and the codecs each offers.
//!
//! Every host validates requests against this one policy. It is narrower than what the muxers
//! accept: a container offers only codecs its mainstream players decode. `QuickTime` does not
//! play VP9, AV1 or Opus in MOV, `WebM` is VP8/VP9/AV1 with Opus/Vorbis by definition,
//! `ProRes` is offered in MOV only, and WAVE holds PCM sound and no video. Whether a runtime can
//! encode a codec is up to each host.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{AudioCodec, PcmSampleFormat, VideoCodec};

/// What an export's sound is stored as: an encoded codec, or PCM in a WAVE file.
///
/// Containers offer them per [`Container::audio_codecs`].
#[derive(Copy, Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExportAudioCodec {
    /// AAC-LC.
    Aac,
    /// Opus.
    Opus,
    /// 32-bit IEEE float PCM, the mix's own samples.
    PcmF32,
    /// 24-bit signed integer PCM.
    PcmS24,
    /// 16-bit signed integer PCM.
    PcmS16,
}

impl ExportAudioCodec {
    /// Every codec, in the order the engine lists them.
    pub const ALL: [Self; 5] = [
        Self::Aac,
        Self::Opus,
        Self::PcmF32,
        Self::PcmS24,
        Self::PcmS16,
    ];

    /// Stable identifier used by every protocol and binding.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aac => "aac",
            Self::Opus => "opus",
            Self::PcmF32 => "pcm-f32",
            Self::PcmS24 => "pcm-s24",
            Self::PcmS16 => "pcm-s16",
        }
    }

    /// The codec an encoder writes it with, at a rate; `None` for PCM.
    #[must_use]
    pub const fn encoded(self) -> Option<AudioCodec> {
        match self {
            Self::Aac => Some(AudioCodec::Aac),
            Self::Opus => Some(AudioCodec::Opus),
            Self::PcmF32 | Self::PcmS24 | Self::PcmS16 => None,
        }
    }

    /// The sample format PCM is stored in; `None` for an encoded codec.
    #[must_use]
    pub const fn pcm(self) -> Option<PcmSampleFormat> {
        match self {
            Self::Aac | Self::Opus => None,
            Self::PcmF32 => Some(PcmSampleFormat::F32),
            Self::PcmS24 => Some(PcmSampleFormat::S24),
            Self::PcmS16 => Some(PcmSampleFormat::S16),
        }
    }
}

impl From<AudioCodec> for ExportAudioCodec {
    fn from(codec: AudioCodec) -> Self {
        match codec {
            AudioCodec::Aac => Self::Aac,
            AudioCodec::Opus => Self::Opus,
        }
    }
}

impl fmt::Display for ExportAudioCodec {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for ExportAudioCodec {
    type Err = ContainerError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|codec| codec.as_str() == value)
            .ok_or_else(|| ContainerError::UnknownAudioCodec(value.to_owned()))
    }
}

/// The file format an export is written in.
#[derive(Copy, Clone, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Container {
    /// ISO base media file (MP4).
    Mp4,
    /// `QuickTime` movie.
    Mov,
    /// Matroska.
    Mkv,
    /// `WebM`, the Matroska subset browsers play.
    Webm,
    /// RIFF WAVE: PCM sound, no video.
    Wav,
}

impl Container {
    /// Every container, in the order the engine lists them.
    pub const ALL: [Self; 5] = [Self::Mp4, Self::Mov, Self::Mkv, Self::Webm, Self::Wav];

    /// Stable identifier used by every protocol and binding.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Mov => "mov",
            Self::Mkv => "mkv",
            Self::Webm => "webm",
            Self::Wav => "wav",
        }
    }

    /// Lowercase file extensions without the dot; the first is the preferred one.
    #[must_use]
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Mp4 => &["mp4", "m4v"],
            Self::Mov => &["mov"],
            Self::Mkv => &["mkv"],
            Self::Webm => &["webm"],
            Self::Wav => &["wav"],
        }
    }

    /// Further extensions accepted only for an output without video.
    #[must_use]
    pub const fn audio_only_extensions(self) -> &'static [&'static str] {
        match self {
            Self::Mp4 => &["m4a"],
            Self::Mov | Self::Mkv | Self::Webm | Self::Wav => &[],
        }
    }

    /// The MIME type of a file in this container that has video, or of any WAVE file.
    #[must_use]
    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Mp4 => "video/mp4",
            Self::Mov => "video/quicktime",
            Self::Mkv => "video/x-matroska",
            Self::Webm => "video/webm",
            Self::Wav => "audio/wav",
        }
    }

    /// The MIME type of a file in this container that holds sound only.
    #[must_use]
    pub const fn audio_mime_type(self) -> &'static str {
        match self {
            Self::Mp4 => "audio/mp4",
            Self::Mov => "video/quicktime",
            Self::Mkv => "audio/x-matroska",
            Self::Webm => "audio/webm",
            Self::Wav => "audio/wav",
        }
    }

    /// Video codecs the container offers, the default first; none for a container that holds
    /// sound only.
    #[must_use]
    pub const fn video_codecs(self) -> &'static [VideoCodec] {
        match self {
            Self::Mp4 | Self::Mkv => &[
                VideoCodec::H264,
                VideoCodec::Hevc,
                VideoCodec::Vp9,
                VideoCodec::Av1,
                VideoCodec::Mpeg4Part2,
            ],
            Self::Mov => &[
                VideoCodec::H264,
                VideoCodec::Hevc,
                VideoCodec::Mpeg4Part2,
                VideoCodec::ProRes,
            ],
            // VP9 first: it has a fast software encoder and every browser decodes it.
            Self::Webm => &[VideoCodec::Vp9, VideoCodec::Av1],
            Self::Wav => &[],
        }
    }

    /// Audio codecs the container offers, the default first, in fallback order.
    #[must_use]
    pub const fn audio_codecs(self) -> &'static [ExportAudioCodec] {
        match self {
            Self::Mp4 | Self::Mkv => &[ExportAudioCodec::Aac, ExportAudioCodec::Opus],
            Self::Mov => &[ExportAudioCodec::Aac],
            Self::Webm => &[ExportAudioCodec::Opus],
            Self::Wav => &[
                ExportAudioCodec::PcmF32,
                ExportAudioCodec::PcmS24,
                ExportAudioCodec::PcmS16,
            ],
        }
    }

    /// The video codec an export in this container gets when it names none; `None` for a
    /// container that holds sound only.
    #[must_use]
    pub const fn default_video_codec(self) -> Option<VideoCodec> {
        self.video_codecs().first().copied()
    }

    /// The audio codec an export in this container gets when it names none.
    #[must_use]
    pub const fn default_audio_codec(self) -> ExportAudioCodec {
        self.audio_codecs()[0]
    }

    /// Whether the container offers `codec`.
    #[must_use]
    pub fn offers_video(self, codec: VideoCodec) -> bool {
        self.video_codecs().contains(&codec)
    }

    /// Whether the container offers `codec`.
    #[must_use]
    pub fn offers_audio(self, codec: impl Into<ExportAudioCodec>) -> bool {
        self.audio_codecs().contains(&codec.into())
    }

    /// The container named by an output extension (without the dot), case-insensitively.
    #[must_use]
    pub fn from_extension(extension: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|container| names(container.extensions(), extension))
    }

    /// The container an extension names for an output without video only.
    #[must_use]
    pub fn from_audio_only_extension(extension: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|container| names(container.audio_only_extensions(), extension))
    }
}

fn names(extensions: &[&str], extension: &str) -> bool {
    extensions
        .iter()
        .any(|known| known.eq_ignore_ascii_case(extension))
}

fn accepted_extensions(container: Container, include_video: bool) -> Vec<&'static str> {
    let mut accepted = container.extensions().to_vec();
    if !include_video {
        accepted.extend(container.audio_only_extensions());
    }
    accepted
}

impl fmt::Display for Container {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for Container {
    type Err = ContainerError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|container| container.as_str() == value)
            .ok_or_else(|| ContainerError::Unknown(value.to_owned()))
    }
}

/// Why a container request cannot be resolved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ContainerError {
    /// A container name outside [`Container::ALL`].
    Unknown(String),
    /// An audio codec name outside [`ExportAudioCodec::ALL`].
    UnknownAudioCodec(String),
    /// No container was named and the extension names none.
    UnknownExtension {
        /// The output's extension, `None` when it has none.
        extension: Option<String>,
        /// Whether the output has video, which decides the extensions it may end in.
        include_video: bool,
    },
    /// The output's extension is not one of the named container's.
    ExtensionMismatch {
        /// The container the request named.
        container: Container,
        /// The output's extension, empty when it has none.
        extension: String,
        /// Whether the output has video, which decides the extensions it may end in.
        include_video: bool,
    },
    /// The output's extension is one the container takes only without video.
    AudioOnlyExtension {
        /// The container the extension names.
        container: Container,
        /// The output's extension.
        extension: String,
    },
    /// The output has neither video nor audio.
    NoStreams,
    /// The container holds sound only and the output has video.
    VideoNotOffered {
        /// The resolved container.
        container: Container,
    },
    /// A video codec was named for an output without video.
    VideoCodecWithoutVideo {
        /// The requested codec.
        codec: VideoCodec,
    },
    /// The container does not offer the requested video codec.
    VideoCodecNotOffered {
        /// The resolved container.
        container: Container,
        /// The requested codec.
        codec: VideoCodec,
    },
    /// The container does not offer the requested audio codec.
    AudioCodecNotOffered {
        /// The resolved container.
        container: Container,
        /// The requested codec.
        codec: ExportAudioCodec,
    },
}

impl ContainerError {
    /// The export request field the error is about, in the hosts' JSON spelling.
    #[must_use]
    pub const fn field(&self) -> &'static str {
        match self {
            Self::Unknown(_) => "container",
            Self::UnknownExtension { .. }
            | Self::ExtensionMismatch { .. }
            | Self::AudioOnlyExtension { .. } => "output",
            Self::NoStreams | Self::VideoNotOffered { .. } => "includeVideo",
            Self::VideoCodecWithoutVideo { .. } | Self::VideoCodecNotOffered { .. } => "videoCodec",
            Self::UnknownAudioCodec(_) | Self::AudioCodecNotOffered { .. } => "audioCodec",
        }
    }
}

fn dotted(extensions: &[&str]) -> String {
    let dotted: Vec<String> = extensions.iter().map(|ext| format!(".{ext}")).collect();
    dotted.join(", ")
}

pub(crate) fn listed<T>(items: &[T], name: impl Fn(&T) -> &'static str) -> String {
    items.iter().map(name).collect::<Vec<_>>().join(", ")
}

impl fmt::Display for ContainerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown(name) => write!(
                formatter,
                "unknown container \"{name}\"; expected one of {}",
                listed(&Container::ALL, |container| container.as_str())
            ),
            Self::UnknownAudioCodec(name) => write!(
                formatter,
                "unknown audio codec \"{name}\"; expected one of {}",
                listed(&ExportAudioCodec::ALL, |codec| codec.as_str())
            ),
            Self::UnknownExtension {
                extension,
                include_video,
            } => {
                let every: Vec<&str> = Container::ALL
                    .into_iter()
                    .filter(|container| !(*include_video && container.video_codecs().is_empty()))
                    .flat_map(|container| accepted_extensions(container, *include_video))
                    .collect();
                match extension {
                    Some(extension) => write!(
                        formatter,
                        "the output extension \".{extension}\" names no container; use one of {}",
                        dotted(&every)
                    ),
                    None => write!(
                        formatter,
                        "the output has no extension to name its container; use one of {}",
                        dotted(&every)
                    ),
                }
            }
            Self::ExtensionMismatch {
                container,
                extension,
                include_video,
            } => {
                let found = if extension.is_empty() {
                    "no extension".to_owned()
                } else {
                    format!("\".{extension}\"")
                };
                write!(
                    formatter,
                    "a {container} output must end in {}, not {found}",
                    dotted(&accepted_extensions(*container, *include_video))
                )
            }
            Self::AudioOnlyExtension {
                container,
                extension,
            } => write!(
                formatter,
                "\".{extension}\" names a {container} output without video; a {container} \
                 output with video ends in {}",
                dotted(container.extensions())
            ),
            Self::NoStreams => {
                formatter.write_str("an output without video and without audio holds nothing")
            }
            Self::VideoNotOffered { container } => write!(
                formatter,
                "{container} holds sound only; it takes an output without video"
            ),
            Self::VideoCodecWithoutVideo { codec } => write!(
                formatter,
                "video codec {} was named for an output without video",
                codec.as_str()
            ),
            Self::VideoCodecNotOffered { container, codec } => write!(
                formatter,
                "{container} does not offer video codec {}; it offers {}",
                codec.as_str(),
                listed(container.video_codecs(), |codec| codec.as_str())
            ),
            Self::AudioCodecNotOffered { container, codec } => write!(
                formatter,
                "{container} does not offer audio codec {}; it offers {}",
                codec.as_str(),
                listed(container.audio_codecs(), |codec| codec.as_str())
            ),
        }
    }
}

impl std::error::Error for ContainerError {}

/// What an export asks to be written as.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ExportFormatRequest<'a> {
    /// The container, when the request names one.
    pub container: Option<Container>,
    /// The output's extension without the dot, empty for a path without one; `None` without a
    /// path.
    pub output_extension: Option<&'a str>,
    /// The video codec, when the request names one.
    pub video: Option<VideoCodec>,
    /// The audio codec, when the request names one.
    pub audio: Option<ExportAudioCodec>,
    /// Whether the output has a video stream.
    pub include_video: bool,
    /// Whether the output has an audio stream.
    pub include_audio: bool,
}

impl Default for ExportFormatRequest<'_> {
    /// Names nothing, with video and audio.
    fn default() -> Self {
        Self {
            container: None,
            output_extension: None,
            video: None,
            audio: None,
            include_video: true,
            include_audio: true,
        }
    }
}

/// The container and codecs an export writes.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ExportFormat {
    /// The output container.
    pub container: Container,
    /// The video codec; `None` for an output without video.
    pub video: Option<VideoCodec>,
    /// The audio codec, used when the output has audio.
    pub audio: ExportAudioCodec,
}

/// Resolves an export's container and codecs.
///
/// - Without a container, the output extension decides; with neither, the container is MP4.
/// - A named container and the output extension must agree. An output without video may also
///   end in one of the container's [`Container::audio_only_extensions`].
/// - An output has video, audio or both; a container that holds sound only takes no video, and
///   an output without video names no video codec.
/// - A missing codec takes the container default; a named codec must be offered.
///
/// # Errors
/// Returns the first [`ContainerError`] in the order above.
pub fn resolve_export_format(
    request: &ExportFormatRequest<'_>,
) -> Result<ExportFormat, ContainerError> {
    let ExportFormatRequest {
        container,
        output_extension,
        video,
        audio,
        include_video,
        include_audio,
    } = *request;
    let container = match (container, output_extension) {
        (Some(container), Some(extension)) => {
            if include_video && names(container.audio_only_extensions(), extension) {
                return Err(ContainerError::AudioOnlyExtension {
                    container,
                    extension: extension.to_owned(),
                });
            }
            if !names(&accepted_extensions(container, include_video), extension) {
                return Err(ContainerError::ExtensionMismatch {
                    container,
                    extension: extension.to_owned(),
                    include_video,
                });
            }
            container
        }
        (Some(container), None) => container,
        (None, Some(extension)) => match Container::from_extension(extension) {
            Some(container) => container,
            None => match Container::from_audio_only_extension(extension) {
                Some(container) if !include_video => container,
                Some(container) => {
                    return Err(ContainerError::AudioOnlyExtension {
                        container,
                        extension: extension.to_owned(),
                    });
                }
                None => {
                    return Err(ContainerError::UnknownExtension {
                        extension: (!extension.is_empty()).then(|| extension.to_owned()),
                        include_video,
                    });
                }
            },
        },
        (None, None) => Container::Mp4,
    };
    if !include_video && !include_audio {
        return Err(ContainerError::NoStreams);
    }
    let video = if include_video {
        let Some(default) = container.default_video_codec() else {
            return Err(ContainerError::VideoNotOffered { container });
        };
        let video = video.unwrap_or(default);
        if !container.offers_video(video) {
            return Err(ContainerError::VideoCodecNotOffered {
                container,
                codec: video,
            });
        }
        Some(video)
    } else {
        if let Some(codec) = video {
            return Err(ContainerError::VideoCodecWithoutVideo { codec });
        }
        None
    };
    let audio = audio.unwrap_or(container.default_audio_codec());
    if !container.offers_audio(audio) {
        return Err(ContainerError::AudioCodecNotOffered {
            container,
            codec: audio,
        });
    }
    Ok(ExportFormat {
        container,
        video,
        audio,
    })
}

#[cfg(test)]
#[path = "container_tests.rs"]
mod tests;
