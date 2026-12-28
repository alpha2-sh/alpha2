//! What an extractor declares, and what one run asks of it.

use crate::{AudioTap, TapPoint};
use alpha2_media::SourceId;
use alpha2_model::{AudioNodeRef, DataInterpolation, DataKind, DataSetId};
use alpha2_time::{FrameRate, MediaTime, TimeRange};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The longest edge of a delivered video frame when the descriptor gives none.
pub const DEFAULT_MAX_SIZE: u32 = 960;
/// Audio frames per delivered block when the descriptor gives none.
pub const DEFAULT_BLOCK_FRAMES: u32 = 1024;
/// The range of `block_frames` a descriptor may declare.
pub const BLOCK_FRAMES_RANGE: std::ops::RangeInclusive<u32> = 64..=65_536;
/// Most outputs one extractor declares.
pub const MAX_EXTRACTOR_OUTPUTS: usize = 32;
/// Most passes one request asks for.
pub const MAX_EXTRACTOR_PASSES: usize = 64;
/// The longest output `label`, in characters.
pub const MAX_OUTPUT_LABEL_CHARS: usize = 80;
/// The longest output `description`, in characters.
pub const MAX_OUTPUT_DESCRIPTION_CHARS: usize = 400;

/// Compute backend a plugin recommends running on.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackendRecommendation {
    /// Run on the CPU.
    Cpu,
    /// Run on the GPU when available.
    Gpu,
}

/// What an extractor declares, with its identity, the input it reads and the outputs it emits.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    /// Reverse-DNS id; `alpha2.` is reserved for first-party plugins by convention.
    pub id: String,
    /// The output contract's version.
    pub version: u32,
    /// What the extractor reads.
    pub input: InputSpec,
    /// JSON Schema of the request's `params`, for interfaces and validation by surface helpers.
    #[serde(default = "empty_schema")]
    pub params_schema: serde_json::Value,
    /// The outputs it emits, by name.
    pub outputs: Vec<OutputSpec>,
    /// Compute backend the plugin recommends, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_backend: Option<BackendRecommendation>,
}

fn empty_schema() -> serde_json::Value {
    serde_json::json!({})
}

/// What an extractor reads.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "media", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputSpec {
    /// Pictures.
    Video {
        /// The inputs it can read.
        from: Vec<InputFrom>,
        /// The pixel format delivered.
        format: VideoFormat,
        /// The longest edge a delivered frame may have, in pixels.
        #[serde(default = "default_max_size")]
        max_size: u32,
    },
    /// Sound.
    Audio {
        /// The inputs it can read.
        from: Vec<InputFrom>,
        /// The sample format delivered.
        format: AudioFormat,
        /// The rate it needs, if fixed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sample_rate: Option<u32>,
        /// The channel layout it needs, if fixed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channels: Option<AudioChannels>,
        /// Frames per delivered block, in [`BLOCK_FRAMES_RANGE`].
        #[serde(default = "default_block_frames")]
        block_frames: u32,
    },
}

const fn default_max_size() -> u32 {
    DEFAULT_MAX_SIZE
}

const fn default_block_frames() -> u32 {
    DEFAULT_BLOCK_FRAMES
}

impl InputSpec {
    /// The inputs the extractor can read.
    #[must_use]
    pub fn from(&self) -> &[InputFrom] {
        match self {
            Self::Video { from, .. } | Self::Audio { from, .. } => from,
        }
    }
}

/// Which clock an extractor reads on.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputFrom {
    /// A source, in source time; its outputs are anchored to that source.
    Source,
    /// The rendered timeline, in timeline time; its outputs are anchored to the timeline.
    Timeline,
}

/// How delivered video frames are packed.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoFormat {
    /// Four bytes a pixel: straight-alpha, sRGB-encoded RGBA.
    Rgba8,
    /// One byte a pixel: BT.709 Y' of the sRGB-encoded RGB.
    Luma8,
}

impl VideoFormat {
    /// Bytes a pixel.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 => 4,
            Self::Luma8 => 1,
        }
    }
}

/// How delivered audio is stored.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioFormat {
    /// Planar 32-bit float, channel after channel.
    F32,
}

/// Which channels delivered audio has.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioChannels {
    /// One channel, the mixer's equal-weight downmix.
    Mono,
    /// The source's (or the mix's) own channels.
    Source,
}

/// How emitted video mattes are packed.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MaskFormat {
    /// One byte a pixel, full range `0..=255` (0 background, 255 foreground).
    Luma8,
}

/// One project data output an extractor emits.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(rename = "DataOutput"))]
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DataOutputSpec {
    /// Its name, unique among the outputs.
    pub name: String,
    /// The kind of data it holds.
    pub kind: DataKind,
    /// Channel names, for `points` and `scalars`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<String>,
    /// How the values read between samples, for the sampled kinds; `hold` when left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpolation: Option<DataInterpolation>,
    /// How the output is usually used, for interfaces. The engine ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggest: Option<Suggest>,
    /// The output's name in an interface, plain text without control characters. The engine
    /// ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(length(min = 1, max = MAX_OUTPUT_LABEL_CHARS), regex(pattern = PLAIN_TEXT_PATTERN))
    )]
    pub label: Option<String>,
    /// What the output holds, for an interface, plain text without control characters. The
    /// engine ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(
        feature = "schema",
        schemars(length(max = MAX_OUTPUT_DESCRIPTION_CHARS), regex(pattern = PLAIN_TEXT_PATTERN))
    )]
    pub description: Option<String>,
}

/// One output a plugin emits.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(from = "RawOutputSpec", into = "RawOutputSpec")]
pub enum OutputSpec {
    /// A project data output, for `extractor` plugins.
    Data(DataOutputSpec),
    /// A derived audio output, for `processor` plugins.
    Audio {
        /// Its name, unique among the outputs.
        name: String,
        /// The sample format emitted.
        format: AudioFormat,
        /// Fixed output sample rate, when the processor always emits one rate.
        sample_rate: Option<u32>,
        /// Output channel layout.
        channels: AudioChannels,
        /// The output's name in an interface, plain text without control characters.
        label: Option<String>,
        /// What the output holds, for an interface, plain text without control characters.
        description: Option<String>,
    },
    /// A derived grayscale matte video output, for `processor` plugins.
    VideoMatte {
        /// Its name, unique among the outputs.
        name: String,
        /// The pixel format emitted.
        format: MaskFormat,
        /// Longest edge of emitted matte frames, when bounded.
        max_size: Option<u32>,
        /// The output's name in an interface, plain text without control characters.
        label: Option<String>,
        /// What the output holds, for an interface, plain text without control characters.
        description: Option<String>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RawDataOutput {
    name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    channels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interpolation: Option<DataInterpolation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    suggest: Option<Suggest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum RawOutputSpec {
    Points(RawDataOutput),
    Scalars(RawDataOutput),
    Similarity(RawDataOutput),
    Words(RawDataOutput),
    Intervals(RawDataOutput),
    Audio {
        name: String,
        format: AudioFormat,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sample_rate: Option<u32>,
        channels: AudioChannels,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    VideoMatte {
        name: String,
        format: MaskFormat,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_size: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
}

impl From<RawOutputSpec> for OutputSpec {
    fn from(raw: RawOutputSpec) -> Self {
        let data = |kind: DataKind, raw: RawDataOutput| {
            Self::Data(DataOutputSpec {
                name: raw.name,
                kind,
                channels: raw.channels,
                interpolation: raw.interpolation,
                suggest: raw.suggest,
                label: raw.label,
                description: raw.description,
            })
        };
        match raw {
            RawOutputSpec::Points(raw) => data(DataKind::Points, raw),
            RawOutputSpec::Scalars(raw) => data(DataKind::Scalars, raw),
            RawOutputSpec::Similarity(raw) => data(DataKind::Similarity, raw),
            RawOutputSpec::Words(raw) => data(DataKind::Words, raw),
            RawOutputSpec::Intervals(raw) => data(DataKind::Intervals, raw),
            RawOutputSpec::Audio {
                name,
                format,
                sample_rate,
                channels,
                label,
                description,
            } => Self::Audio {
                name,
                format,
                sample_rate,
                channels,
                label,
                description,
            },
            RawOutputSpec::VideoMatte {
                name,
                format,
                max_size,
                label,
                description,
            } => Self::VideoMatte {
                name,
                format,
                max_size,
                label,
                description,
            },
        }
    }
}

impl From<OutputSpec> for RawOutputSpec {
    fn from(output: OutputSpec) -> Self {
        match output {
            OutputSpec::Data(data) => {
                let raw = RawDataOutput {
                    name: data.name,
                    channels: data.channels,
                    interpolation: data.interpolation,
                    suggest: data.suggest,
                    label: data.label,
                    description: data.description,
                };
                match data.kind {
                    DataKind::Points => Self::Points(raw),
                    DataKind::Scalars => Self::Scalars(raw),
                    DataKind::Similarity => Self::Similarity(raw),
                    DataKind::Words => Self::Words(raw),
                    DataKind::Intervals => Self::Intervals(raw),
                }
            }
            OutputSpec::Audio {
                name,
                format,
                sample_rate,
                channels,
                label,
                description,
            } => Self::Audio {
                name,
                format,
                sample_rate,
                channels,
                label,
                description,
            },
            OutputSpec::VideoMatte {
                name,
                format,
                max_size,
                label,
                description,
            } => Self::VideoMatte {
                name,
                format,
                max_size,
                label,
                description,
            },
        }
    }
}

#[cfg(feature = "schema")]
mod output_schema {
    use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};

    use super::{
        AudioChannels, AudioFormat, DataOutputSpec, MAX_OUTPUT_DESCRIPTION_CHARS,
        MAX_OUTPUT_LABEL_CHARS, MaskFormat, PLAIN_TEXT_PATTERN,
    };

    /// A derived audio output, for `processor` plugins.
    #[derive(JsonSchema)]
    #[schemars(deny_unknown_fields, rename = "AudioOutput")]
    #[expect(dead_code, reason = "a shape for the schema alone")]
    struct AudioOutputEntry {
        /// Its name, unique among the outputs.
        name: String,
        /// Discriminator: `audio`.
        #[schemars(extend("const" = "audio"))]
        kind: String,
        /// The sample format emitted.
        format: AudioFormat,
        /// Fixed output sample rate, when the processor always emits one rate.
        sample_rate: Option<u32>,
        /// Output channel layout.
        channels: AudioChannels,
        /// The output's name in an interface, plain text without control characters.
        #[schemars(length(min = 1, max = MAX_OUTPUT_LABEL_CHARS), regex(pattern = PLAIN_TEXT_PATTERN))]
        label: Option<String>,
        /// What the output holds, for an interface, plain text without control characters.
        #[schemars(length(max = MAX_OUTPUT_DESCRIPTION_CHARS), regex(pattern = PLAIN_TEXT_PATTERN))]
        description: Option<String>,
    }

    /// A derived grayscale matte video output, for `processor` plugins.
    #[derive(JsonSchema)]
    #[schemars(deny_unknown_fields, rename = "VideoMatteOutput")]
    #[expect(dead_code, reason = "a shape for the schema alone")]
    struct VideoMatteOutputEntry {
        /// Its name, unique among the outputs.
        name: String,
        /// Discriminator: `video_matte`.
        #[schemars(extend("const" = "video_matte"))]
        kind: String,
        /// The pixel format emitted.
        format: MaskFormat,
        /// Longest edge of emitted matte frames, when bounded.
        max_size: Option<u32>,
        /// The output's name in an interface, plain text without control characters.
        #[schemars(length(min = 1, max = MAX_OUTPUT_LABEL_CHARS), regex(pattern = PLAIN_TEXT_PATTERN))]
        label: Option<String>,
        /// What the output holds, for an interface, plain text without control characters.
        #[schemars(length(max = MAX_OUTPUT_DESCRIPTION_CHARS), regex(pattern = PLAIN_TEXT_PATTERN))]
        description: Option<String>,
    }

    impl JsonSchema for super::OutputSpec {
        fn schema_name() -> std::borrow::Cow<'static, str> {
            "OutputSpec".into()
        }

        fn json_schema(generator: &mut SchemaGenerator) -> Schema {
            json_schema!({
                "description": "One output a plugin emits: a project data set for extractors, or \
                                derived audio or matte video for processors.",
                "oneOf": [
                    generator.subschema_for::<DataOutputSpec>(),
                    generator.subschema_for::<AudioOutputEntry>(),
                    generator.subschema_for::<VideoMatteOutputEntry>(),
                ]
            })
        }
    }
}

#[cfg(feature = "schema")]
pub(super) const PLAIN_TEXT_PATTERN: &str = r"^[^\u0000-\u001F\u007F-\u009F]*$";

pub(super) fn plain_text(text: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&text.chars().count()) && !text.chars().any(char::is_control)
}

impl DataOutputSpec {
    /// Numbers per sample of this output, channels times components; zero for words and intervals.
    #[must_use]
    pub fn sample_width(&self) -> usize {
        match self.kind {
            DataKind::Points => self.channels.len() * 2,
            DataKind::Scalars => self.channels.len(),
            DataKind::Similarity => alpha2_model::SIMILARITY_ARITY,
            DataKind::Words | DataKind::Intervals => 0,
        }
    }

    /// The most samples, words or intervals one data set of this output holds, from the data
    /// limits ([`alpha2_model::MAX_DATA_VALUES`] counts numbers, not samples).
    #[must_use]
    pub fn max_items(&self) -> usize {
        match self.kind {
            DataKind::Points | DataKind::Scalars | DataKind::Similarity => {
                alpha2_model::MAX_DATA_VALUES / self.sample_width().max(1)
            }
            DataKind::Words => alpha2_model::MAX_DATA_WORDS,
            DataKind::Intervals => alpha2_model::MAX_DATA_INTERVALS,
        }
    }
}

impl OutputSpec {
    /// The output's name, unique among the descriptor's outputs.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Data(data) => &data.name,
            Self::Audio { name, .. } | Self::VideoMatte { name, .. } => name,
        }
    }

    /// The output's interface label, if any.
    #[must_use]
    pub fn label(&self) -> Option<&str> {
        match self {
            Self::Data(data) => data.label.as_deref(),
            Self::Audio { label, .. } | Self::VideoMatte { label, .. } => label.as_deref(),
        }
    }

    /// The output's interface description, if any.
    #[must_use]
    pub fn description(&self) -> Option<&str> {
        match self {
            Self::Data(data) => data.description.as_deref(),
            Self::Audio { description, .. } | Self::VideoMatte { description, .. } => {
                description.as_deref()
            }
        }
    }

    /// The data output specification, for an extractor output.
    #[must_use]
    pub const fn as_data(&self) -> Option<&DataOutputSpec> {
        match self {
            Self::Data(data) => Some(data),
            Self::Audio { .. } | Self::VideoMatte { .. } => None,
        }
    }

    /// Whether this output produces derived media (`audio` or `video_matte`).
    #[must_use]
    pub const fn is_media(&self) -> bool {
        matches!(self, Self::Audio { .. } | Self::VideoMatte { .. })
    }

    /// Numbers per sample of this output; zero for words, intervals and media outputs.
    #[must_use]
    pub fn sample_width(&self) -> usize {
        self.as_data().map_or(0, DataOutputSpec::sample_width)
    }

    /// The most items one data set of this output holds; zero for media outputs.
    #[must_use]
    pub fn max_items(&self) -> usize {
        self.as_data().map_or(0, DataOutputSpec::max_items)
    }
}

/// The kind of record an output takes from a plugin.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputKind {
    /// Samples, for points, scalars and similarity data.
    Sample,
    /// Words.
    Word,
    /// Intervals.
    Interval,
    /// Audio blocks.
    Audio,
    /// Mask frames.
    VideoMatte,
}

impl OutputKind {
    /// The kind's name, as it is serialized.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Sample => "sample",
            Self::Word => "word",
            Self::Interval => "interval",
            Self::Audio => "audio",
            Self::VideoMatte => "video_matte",
        }
    }
}

/// What one plugin call may emit to an output.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OutputCap {
    /// The output's name.
    pub name: String,
    /// The most records one call may emit to it.
    pub items: usize,
    /// The records it takes.
    pub kind: OutputKind,
}

/// The most audio blocks or mask frames one plugin call may emit to a media output.
pub const MAX_MEDIA_RECORDS_PER_CALL: usize = 65_536;

impl Descriptor {
    /// What one plugin call may emit to each output, in the order of `outputs`.
    #[must_use]
    pub fn output_caps(&self) -> Vec<OutputCap> {
        self.outputs
            .iter()
            .map(|output| OutputCap {
                name: output.name().to_owned(),
                items: if output.is_media() {
                    MAX_MEDIA_RECORDS_PER_CALL
                } else {
                    output.max_items()
                },
                kind: match output {
                    OutputSpec::Data(data) => match data.kind {
                        DataKind::Points | DataKind::Scalars | DataKind::Similarity => {
                            OutputKind::Sample
                        }
                        DataKind::Words => OutputKind::Word,
                        DataKind::Intervals => OutputKind::Interval,
                    },
                    OutputSpec::Audio { .. } => OutputKind::Audio,
                    OutputSpec::VideoMatte { .. } => OutputKind::VideoMatte,
                },
            })
            .collect()
    }
}

/// How an output is usually used.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Suggest {
    /// Values bind to it.
    Bind,
    /// `remove_ranges` applies it.
    RemoveRanges,
    /// `split_at` applies it.
    SplitAt,
}

/// One run of an extractor.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ExtractRequest {
    /// The descriptor's id.
    pub extractor: String,
    /// The descriptor's version.
    pub version: u32,
    /// Parameters, validated against the descriptor's schema by the surface helper.
    #[serde(default)]
    pub params: serde_json::Map<String, serde_json::Value>,
    /// What is read.
    pub input: RequestInput,
    /// For each output recorded, the data set id it becomes; outputs left out are discarded.
    pub outputs: BTreeMap<String, DataSetId>,
}

/// What a run reads.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RequestInput {
    /// The clock read.
    pub from: InputFrom,
    /// The source, for source input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<SourceId>,
    /// The interval read, on that clock.
    pub range: TimeRange,
    /// The passes; none means one forward pass from the range start.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passes: Vec<Pass>,
    /// The longest edge of delivered frames; at most the descriptor's `max_size`, its default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
    /// The frame rate of timeline frames, the project's by default. For source frames, a grid
    /// over the range: each frame shown at a grid time is delivered once, at its own pts; every
    /// decoded frame by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<FrameRate>,
    /// The source's audio stream ordinal, for source audio; the default track when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<u32>,
    /// The audio rate; the descriptor's if fixed, else the project's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    /// The audio channels; the descriptor's if fixed, else mono.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<AudioChannels>,
    /// The track or bus whose sound is read, for timeline audio; the master output by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<AudioNodeRef>,
    /// Where `node` is read, after its fader by default; only with `node`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tap: Option<TapPoint>,
}

impl RequestInput {
    /// The track or bus `node` and `tap` name, read after its fader when `tap` is absent.
    #[must_use]
    pub fn audio_tap(&self) -> Option<AudioTap> {
        self.node.clone().map(|node| AudioTap {
            node,
            point: self.tap.unwrap_or_default(),
        })
    }
}

/// One pass of a run, from a start time in one direction.
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pass {
    /// Where the pass starts, inside the range.
    pub start: MediaTime,
    /// Which way it runs.
    pub direction: Direction,
}

/// The direction of a pass.
#[derive(Copy, Clone, Debug, Deserialize, Eq, PartialEq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Toward the range end.
    Forward,
    /// Toward the range start.
    Backward,
}
