use std::fmt;

/// Failure produced by an engine runner.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EngineError {
    /// Timeline evaluation failed.
    Evaluate(alpha2_eval::EvalError),
    /// GPU rendering failed.
    Render(alpha2_render::RenderError),
    /// A quality profile contains an unusable value.
    InvalidQualityProfile,
    /// A frame index or scaled output size cannot be represented.
    OutOfRange,
    /// An exporter requires a non-empty timeline interval.
    EmptyExportRange,
    /// An export schedule exceeds the bounded frame budget.
    ExportTooLarge {
        /// Requested frame count.
        frames: u64,
        /// Largest supported frame count.
        maximum: u64,
    },
    /// A caption or a text generator could not be rasterized or uploaded.
    Text(crate::TextError),
    /// An audio renderer received an unsupported layout, rate, or block size.
    InvalidAudioConfiguration,
    /// A loudness normalization gain whose linear factor is not a finite positive `f32`.
    InvalidNormalizationGain,
    /// The project draws an effect the renderer has not registered (or failed to register).
    UnregisteredEffect {
        /// The effect's id.
        effect: String,
        /// Its version.
        version: u32,
    },
    /// An export step was given a different snapshot than its exporter's.
    ExportProjectChanged,
    /// A 4:2:0 export was asked for an output with an odd width or height.
    ///
    /// Chroma planes are half size and H.264/HEVC crop in two-pixel steps. The canvas may be odd;
    /// making the output even is the host's choice.
    OddExportDimensions {
        /// Output width.
        width: u32,
        /// Output height.
        height: u32,
        /// The nearest even size: odd dimensions one pixel smaller (larger if one pixel).
        suggested: (u32, u32),
    },
    /// A source's audio block does not fit a clip that reads it.
    AudioMisfit {
        /// The clip's id.
        clip: String,
        /// How the block does not fit.
        misfit: AudioMisfit,
    },
}

/// How a source's audio block does not fit a clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioMisfit {
    /// The clip's channel map names a channel the block lacks.
    MissingChannel {
        /// The channel the map names.
        channel: u32,
        /// The block's channel count.
        channels: usize,
    },
    /// The block names another number of speakers than it carries planes.
    Speakers {
        /// The speakers the block names.
        speakers: usize,
        /// The block's channel count.
        channels: usize,
    },
}

impl fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Evaluate(error) => write!(formatter, "timeline evaluation failed: {error}"),
            Self::Render(error) => write!(formatter, "rendering failed: {error}"),
            Self::InvalidQualityProfile => formatter.write_str("quality profile is invalid"),
            Self::OutOfRange => formatter.write_str("timeline or output size is out of range"),
            Self::EmptyExportRange => formatter.write_str("export range must not be empty"),
            Self::ExportTooLarge { frames, maximum } => write!(
                formatter,
                "export requests {frames} frames; the maximum is {maximum}"
            ),
            Self::Text(error) => write!(formatter, "{error}"),
            Self::InvalidAudioConfiguration => {
                formatter.write_str("audio channel layout, sample rate, or block size is invalid")
            }
            Self::InvalidNormalizationGain => formatter.write_str(
                "loudness normalization gain is not finite or past what a 32-bit float factor holds",
            ),
            Self::UnregisteredEffect { effect, version } => write!(
                formatter,
                "the project draws effect {effect}@{version}, which is not registered"
            ),
            Self::ExportProjectChanged => formatter.write_str(
                "an export step was given another project than the export was started with",
            ),
            Self::OddExportDimensions {
                width,
                height,
                suggested: (suggested_width, suggested_height),
            } => write!(
                formatter,
                "4:2:0 video export must have even dimensions, but the output is \
                 {width}x{height}; the nearest even size is {suggested_width}x{suggested_height}"
            ),
            Self::AudioMisfit {
                clip,
                misfit: AudioMisfit::MissingChannel { channel, channels },
            } => write!(
                formatter,
                "clip {clip}: channel {channel} does not exist; the audio stream has {channels} \
                 channels"
            ),
            Self::AudioMisfit {
                clip,
                misfit: AudioMisfit::Speakers { speakers, channels },
            } => write!(
                formatter,
                "clip {clip}: the audio block names {speakers} speakers for {channels} channels"
            ),
        }
    }
}

impl std::error::Error for EngineError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Evaluate(error) => Some(error),
            Self::Render(error) => Some(error),
            Self::Text(error) => Some(error),
            _ => None,
        }
    }
}

impl From<alpha2_eval::EvalError> for EngineError {
    fn from(error: alpha2_eval::EvalError) -> Self {
        Self::Evaluate(error)
    }
}

impl From<alpha2_render::RenderError> for EngineError {
    fn from(error: alpha2_render::RenderError) -> Self {
        Self::Render(error)
    }
}
