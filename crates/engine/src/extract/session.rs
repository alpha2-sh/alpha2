//! The host-driven step machine one run goes through.

use super::descriptor::{
    AudioChannels, BLOCK_FRAMES_RANGE, DataOutputSpec, Descriptor, Direction, ExtractRequest,
    InputFrom, InputSpec, MAX_EXTRACTOR_OUTPUTS, MAX_EXTRACTOR_PASSES,
    MAX_OUTPUT_DESCRIPTION_CHARS, MAX_OUTPUT_LABEL_CHARS, OutputSpec, Pass, RequestInput,
    VideoFormat, plain_text,
};
use super::manifest::{PlaceStep, PluginKind, Refusal};
use super::params::params_problem;
use super::pixels::{luma8_from_rgba8, luma8_into};
use crate::AudioTap;
use alpha2_media::{SourceId, SpeakerLayout};
use alpha2_model::{
    AudioNodeRef, DataAnchor, DataInterpolation, DataInterval, DataKind, DataSamples, DataSet,
    DataSetId, DataValues, DataWord, MadeBy, MediaKind, Project,
};
use alpha2_time::{FrameRate, MediaTime, TICKS_PER_SECOND, TimeRange};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

/// Where a source frame is asked for, relative to what the pass has seen.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FrameFrom {
    /// The frame shown at this time, the last with pts at or before it, else the first frame.
    Start(MediaTime),
    /// The next frame after the one with this pts, in the pass direction.
    After(MediaTime),
}

/// What the host must supply next.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Need {
    /// A source frame; [`ExtractSession::supply_video`] or [`ExtractSession::supply_end`] answers.
    SourceFrame {
        /// The source.
        source: SourceId,
        /// Which frame.
        from: FrameFrom,
        /// The pass direction `from` is relative to.
        direction: Direction,
        /// The longest edge of the delivered frame ([`super::delivered_size`]).
        size: u32,
        /// Always supplied as `rgba8`; the session converts.
        format: VideoFormat,
    },
    /// Source audio, answered by [`ExtractSession::supply_audio`]: exactly `frames` frames,
    /// silence past the end of the stream.
    SourceAudio {
        /// The source.
        source: SourceId,
        /// Its audio stream ordinal, the default track when absent.
        stream: Option<u32>,
        /// The first frame, in samples at `rate` from source time zero.
        start_sample: i64,
        /// How many frames.
        frames: u32,
        /// The sample rate.
        rate: u32,
        /// The channel layout.
        channels: AudioChannels,
    },
    /// A rendered timeline frame, answered by [`ExtractSession::supply_video`].
    TimelineFrame {
        /// The frame's timeline time.
        time: MediaTime,
        /// The longest edge of the delivered frame.
        size: u32,
        /// Always supplied as `rgba8`; the session converts.
        format: VideoFormat,
    },
    /// The timeline's sound, answered like [`Need::SourceAudio`]: the master output after the
    /// limiter, or `tap`, as the project mixer gives them under exact continuity, silent before
    /// timeline zero.
    TimelineAudio {
        /// The first frame, in samples at `rate` from timeline time zero.
        start_sample: i64,
        /// How many frames.
        frames: u32,
        /// The sample rate.
        rate: u32,
        /// The channel layout.
        channels: AudioChannels,
        /// The track or bus read in place of the master output.
        tap: Option<AudioTap>,
    },
}

/// A supplied video frame: tightly packed straight-alpha sRGB RGBA8 at its delivered size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuppliedFrame {
    /// The frame's presentation time on the input's clock.
    pub pts: MediaTime,
    /// The first time a player shows the frame at, `pts` or earlier: a source's frame is shown
    /// from [`alpha2_time::presentation_slack`] before its rounded `pts`. A `hold` value emitted
    /// at `pts` starts here.
    pub shown_from: MediaTime,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 4` bytes, rows top to bottom.
    pub rgba: Vec<u8>,
}

/// A supplied audio block: planar f32, channel after channel.
#[derive(Clone, Debug, PartialEq)]
pub struct SuppliedAudio {
    /// The speaker of each channel, in channel order.
    pub speakers: SpeakerLayout,
    /// `channels * frames` samples.
    pub samples: Vec<f32>,
}

impl SuppliedAudio {
    /// The channel count.
    #[must_use]
    pub fn channels(&self) -> u32 {
        u32::try_from(self.speakers.channels()).unwrap_or(u32::MAX)
    }
}

enum Placement<'a> {
    Bytes,
    Placed,
    Into(&'a mut [u8]),
}

fn frame_fits(
    frame: &SuppliedFrame,
    size: u32,
    format: VideoFormat,
    placement: &Placement<'_>,
) -> Result<(), SessionError> {
    let placed = matches!(placement, Placement::Placed);
    if frame.width == 0 || frame.height == 0 || frame.width.max(frame.height) > size {
        return Err(SessionError::UnexpectedSupply(
            "the frame's size breaks the asked size".to_owned(),
        ));
    }
    if placed && (format != VideoFormat::Rgba8 || !frame.rgba.is_empty()) {
        return Err(SessionError::UnexpectedSupply(
            "a placed frame answers an RGBA need and carries no buffer".to_owned(),
        ));
    }
    let pixels = u64::from(frame.width) * u64::from(frame.height);
    if !placed && u64::try_from(frame.rgba.len()).ok() != pixels.checked_mul(4) {
        return Err(SessionError::UnexpectedSupply(
            "the buffer is not width * height * 4 bytes".to_owned(),
        ));
    }
    let bytes_per_pixel = match format {
        VideoFormat::Rgba8 => 4,
        VideoFormat::Luma8 => 1,
    };
    if let Placement::Into(buffer) = placement
        && u64::try_from(buffer.len()).ok() != pixels.checked_mul(bytes_per_pixel)
    {
        return Err(SessionError::UnexpectedSupply(
            "the memory for the frame is not its delivered length".to_owned(),
        ));
    }
    Ok(())
}

/// A frame handed to the extractor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoInput {
    /// Presentation time on the input's clock.
    pub time: MediaTime,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The pixel format of `bytes`.
    pub format: VideoFormat,
    /// Tightly packed pixels, rows top to bottom.
    pub bytes: Vec<u8>,
}

/// An audio block handed to the extractor.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioInput {
    /// The block's first sample, at `rate` from the clock's zero.
    pub start_sample: i64,
    /// The block's first sample time, the tick at or before it.
    pub start: MediaTime,
    /// Frames in the block.
    pub frames: u32,
    /// The sample rate.
    pub rate: u32,
    /// The channel count.
    pub channels: u32,
    /// `channels * frames` planar samples, channel after channel.
    pub samples: Vec<f32>,
}

/// An input handed to the extractor.
#[derive(Clone, Debug, PartialEq)]
pub enum Delivery {
    /// A video frame.
    Video(VideoInput),
    /// An audio block.
    Audio(AudioInput),
}

/// What the session asks for or hands over next.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The host supplies this.
    Need(Need),
    /// The extractor reads this and emits through [`ExtractSession::emit`].
    Deliver(Delivery),
    /// A pass begins.
    PassBoundary {
        /// The pass's position in the request.
        pass: usize,
        /// Its direction.
        direction: Direction,
    },
    /// Every pass ended; the extractor's end and [`ExtractSession::finish`] follow.
    Done,
}

/// One value an extractor emits.
#[derive(Clone, Debug, PartialEq)]
pub enum Emit {
    /// A sample of a `points`, `scalars` or `similarity` output.
    Sample {
        /// The output's name.
        output: String,
        /// The sample time on the input's clock.
        time: MediaTime,
        /// The sample's numbers, `None` for a lost channel.
        values: Vec<Option<f32>>,
    },
    /// A word of a `words` output.
    Word {
        /// The output's name.
        output: String,
        /// The word.
        word: DataWord,
    },
    /// An interval of an `intervals` output.
    Interval {
        /// The output's name.
        output: String,
        /// The interval.
        interval: DataInterval,
    },
}

impl Emit {
    fn output(&self) -> &str {
        match self {
            Self::Sample { output, .. }
            | Self::Word { output, .. }
            | Self::Interval { output, .. } => output,
        }
    }
}

/// Why a session could not start.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum RequestError {
    /// The request names another extractor or version than the descriptor.
    WrongExtractor,
    /// The descriptor breaks a rule (outputs, block size, size).
    InvalidDescriptor(String),
    /// The params break the descriptor's `params_schema`.
    InvalidParams(String),
    /// The request reads an input the descriptor does not, or a source the project lacks or
    /// that cannot feed the input.
    InvalidInput(String),
    /// The range is empty or negative, or a pass starts outside it.
    InvalidRange,
    /// The range ends past the source's fingerprinted duration, in ticks.
    RangePastSource(i64),
    /// `size` is zero or above the descriptor's `max_size`.
    InvalidSize,
    /// The audio rate or channels conflict with the descriptor's fixed ones, or are invalid.
    InvalidAudio,
    /// The outputs map names an undeclared output, or repeats a data set id.
    InvalidOutputs(String),
}

impl fmt::Display for RequestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongExtractor => {
                formatter.write_str("the request names another extractor or version")
            }
            Self::InvalidDescriptor(why) => write!(formatter, "invalid descriptor: {why}"),
            Self::InvalidParams(why) => write!(formatter, "invalid params: {why}"),
            Self::InvalidInput(why) => write!(formatter, "invalid input: {why}"),
            Self::InvalidRange => {
                formatter.write_str("the range is empty or negative, or a pass starts outside it")
            }
            Self::RangePastSource(duration) => write!(
                formatter,
                "the range ends past the source's duration of {duration} ticks"
            ),
            Self::InvalidSize => {
                formatter.write_str("size is zero or above the descriptor's max_size")
            }
            Self::InvalidAudio => formatter.write_str(
                "the audio rate or channels are invalid or conflict with the descriptor",
            ),
            Self::InvalidOutputs(why) => write!(formatter, "invalid outputs: {why}"),
        }
    }
}

impl std::error::Error for RequestError {}

/// Why the session refused something.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum SessionError {
    /// A supply that does not answer the outstanding need.
    UnexpectedSupply(String),
    /// An emit that breaks a rule.
    InvalidEmit {
        /// Its position among the emits handed over at once.
        index: usize,
        /// The rule broken.
        reason: String,
    },
    /// `finish` before the run is done, or a time emitted twice.
    InvalidResult(String),
    /// A requested media output received no frames or audio samples.
    EmptyOutput(String),
    /// A requested audio output whose range is more sound than a WAV file holds.
    OutputTooLarge {
        /// The output's name.
        output: String,
        /// The size of the file.
        bytes: u64,
        /// The longest range that fits, in ticks.
        longest_ticks: i64,
    },
}

impl fmt::Display for SessionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedSupply(why) => write!(formatter, "unexpected supply: {why}"),
            Self::InvalidEmit { index, reason } => {
                write!(formatter, "invalid emit {index}: {reason}")
            }
            Self::InvalidResult(why) => write!(formatter, "invalid result: {why}"),
            Self::EmptyOutput(output) => {
                write!(formatter, "processor emitted no output for {output}")
            }
            Self::OutputTooLarge {
                output,
                bytes,
                longest_ticks,
            } => {
                let minutes = longest_ticks / TICKS_PER_SECOND / 60;
                write!(
                    formatter,
                    "output {output} would be a WAV file of {bytes} bytes, more than the 4 GiB one \
                     holds; at its rate and channels the longest range is {minutes} minutes \
                     ({longest_ticks} ticks)"
                )
            }
        }
    }
}

impl std::error::Error for SessionError {}

/// How far one pass is, by deliveries and by time.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct PassProgress {
    /// Deliveries handed over.
    pub completed: u64,
    /// Deliveries the pass will hand over, when known; unknown for source frames.
    pub total: Option<u64>,
    /// Ticks of the range the pass reads, from its start to the range's bound in its direction.
    pub span: u64,
    /// Ticks of `span` between the pass's start and its latest delivery's bound (a frame's pts,
    /// a block's far edge), and all of `span` once the pass has ended. Never decreases.
    pub covered: u64,
}

/// The part of a run a progress report describes.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Stage {
    /// Before the first pass, where the extractor's `begin` runs.
    Begin,
    /// Inside a pass.
    Pass,
    /// After the last pass, where the extractor's `end` runs.
    End,
}

impl Stage {
    /// The name every surface reports.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Begin => "begin",
            Self::Pass => "pass",
            Self::End => "end",
        }
    }
}

/// Caller preference for plugin GPU execution.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuPreference {
    /// Let the plugin choose based on host hardware and its own recommendation.
    #[default]
    Auto,
    /// Prefer GPU execution when allowed.
    Gpu,
    /// Force CPU execution.
    Cpu,
}

/// Hardware class of the host GPU adapter exposed to a plugin run.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdapterClass {
    /// Discrete desktop GPU.
    Discrete,
    /// Apple Silicon unified-memory GPU.
    AppleUnified,
    /// Integrated desktop GPU.
    Integrated,
    /// Mobile GPU.
    Mobile,
    /// No eligible hardware GPU adapter.
    #[default]
    None,
}

impl From<alpha2_gpu::PluginAdapterClass> for AdapterClass {
    fn from(value: alpha2_gpu::PluginAdapterClass) -> Self {
        match value {
            alpha2_gpu::PluginAdapterClass::Discrete => Self::Discrete,
            alpha2_gpu::PluginAdapterClass::AppleUnified => Self::AppleUnified,
            alpha2_gpu::PluginAdapterClass::Integrated => Self::Integrated,
            alpha2_gpu::PluginAdapterClass::Mobile => Self::Mobile,
            alpha2_gpu::PluginAdapterClass::None => Self::None,
        }
    }
}

/// Native graphics backend of the host GPU adapter exposed to a plugin run.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackend {
    /// Vulkan backend.
    Vulkan,
    /// Metal backend.
    Metal,
    /// Direct3D 12 backend.
    Dx12,
    /// No supported native GPU backend.
    #[default]
    None,
}

impl From<alpha2_gpu::PluginGpuBackend> for GpuBackend {
    fn from(value: alpha2_gpu::PluginGpuBackend) -> Self {
        match value {
            alpha2_gpu::PluginGpuBackend::Vulkan => Self::Vulkan,
            alpha2_gpu::PluginGpuBackend::Metal => Self::Metal,
            alpha2_gpu::PluginGpuBackend::Dx12 => Self::Dx12,
            alpha2_gpu::PluginGpuBackend::None => Self::None,
        }
    }
}

/// Host GPU availability and caller preference passed to a plugin run.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct GpuHints {
    /// Whether the plugin may initialize GPU execution providers.
    pub allowed: bool,
    /// Effective GPU preference for this run.
    pub preference: GpuPreference,
    /// Hardware class of the probed adapter.
    pub adapter_class: AdapterClass,
    /// Native graphics backend of the probed adapter.
    pub backend: GpuBackend,
}

impl GpuHints {
    /// Hints that disable GPU execution and force CPU.
    #[must_use]
    pub const fn disabled() -> Self {
        Self {
            allowed: false,
            preference: GpuPreference::Cpu,
            adapter_class: AdapterClass::None,
            backend: GpuBackend::None,
        }
    }

    /// Combines a host GPU probe with a caller preference.
    #[must_use]
    pub fn from_probe(info: alpha2_gpu::PluginGpuInfo, preference: GpuPreference) -> Self {
        if !info.allowed {
            return Self::disabled();
        }
        Self {
            allowed: preference != GpuPreference::Cpu,
            preference,
            adapter_class: info.adapter_class.into(),
            backend: info.backend.into(),
        }
    }
}

/// What the extractor is told when the run begins.
#[derive(Clone, Debug, PartialEq)]
pub struct RunContext {
    /// The request's params, which fit the descriptor's `params_schema`.
    pub params: serde_json::Map<String, serde_json::Value>,
    /// The interval read.
    pub range: TimeRange,
    /// The passes, in order.
    pub passes: Vec<Pass>,
    /// The clock read.
    pub from: InputFrom,
    /// For video, the longest edge of delivered frames and their format.
    pub video: Option<(u32, VideoFormat)>,
    /// For audio, the rate, channel layout and block size.
    pub audio: Option<(u32, AudioChannels, u32)>,
    /// For timeline frames, their rate; for source frames read on a grid, the grid's rate.
    pub frame_rate: Option<FrameRate>,
    /// Host GPU hints for native plugin execution, when supplied by the host.
    pub gpu: Option<GpuHints>,
}

#[derive(Clone, Debug)]
enum Input {
    SourceVideo {
        source: SourceId,
        size: u32,
        format: VideoFormat,
        grid: Option<FrameRate>,
    },
    TimelineVideo {
        size: u32,
        format: VideoFormat,
        rate: FrameRate,
    },
    SourceAudio {
        source: SourceId,
        stream: Option<u32>,
        rate: u32,
        channels: AudioChannels,
        block: u32,
    },
    TimelineAudio {
        rate: u32,
        channels: AudioChannels,
        block: u32,
        tap: Option<AudioTap>,
    },
}

/// Where the session is.
#[derive(Clone, Debug)]
enum Phase {
    /// The next pass begins with a boundary.
    BeforePass(usize),
    /// In a pass, asking for its next input.
    Running(Cursor),
    /// A need is outstanding.
    Waiting(Cursor, Need),
    /// A supplied input waits to be handed over; the cursor continues after it.
    Delivering(Cursor, Delivery),
    /// All passes ended.
    Done,
    /// The result was taken.
    Finished,
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    pass: usize,
    /// The last delivered pts for source frames, the next frame index for timeline frames, and the
    /// next block's first sample (forward) or exclusive end (backward) for audio.
    position: Option<i64>,
}

/// The emits of one output, gathered across passes.
#[derive(Default, Debug)]
struct Gathered {
    samples: Vec<(MediaTime, Vec<Option<f32>>)>,
    words: Vec<DataWord>,
    intervals: Vec<DataInterval>,
}

impl Gathered {
    /// Items of the one kind an output gathers.
    fn len(&self) -> usize {
        self.samples.len() + self.words.len() + self.intervals.len()
    }
}

/// Why an emit to `output` was refused at its data limit.
fn over_limit(output: &DataOutputSpec) -> String {
    let (limit, what) = match output.kind {
        DataKind::Points | DataKind::Scalars | DataKind::Similarity => {
            (alpha2_model::MAX_DATA_VALUES, "values")
        }
        DataKind::Words => (alpha2_model::MAX_DATA_WORDS, "words"),
        DataKind::Intervals => (alpha2_model::MAX_DATA_INTERVALS, "intervals"),
    };
    format!("output {} would hold more than {limit} {what}", output.name)
}

#[derive(Debug)]
pub(crate) struct InputStepper {
    input: Input,
    range: TimeRange,
    ends_with_source: bool,
    from: InputFrom,
    passes: Vec<Pass>,
    phase: Phase,
    progress: Vec<PassProgress>,
    delivered: Option<MediaTime>,
    passed_over: Option<MediaTime>,
    delivered_audio: Option<(i64, i64, u32)>,
    shown_from: HashMap<MediaTime, MediaTime>,
    delivered_speakers: Option<SpeakerLayout>,
}

/// One run of an extractor over a range, driven by the host.
///
/// The host loops on [`Self::next`]: it supplies each [`Need`], hands each [`Delivery`] to the
/// extractor and passes the extractor's [`Emit`]s to [`Self::emit`], and stops at
/// [`Step::Done`]. Cancelling is not calling `next` again. [`Self::finish`] returns validated
/// data sets. The session never decodes, renders or reads files.
#[derive(Debug)]
pub struct ExtractSession {
    descriptor: Descriptor,
    request: ExtractRequest,
    stepper: InputStepper,
    anchor: DataAnchor,
    last_time: BTreeMap<String, MediaTime>,
    gathered: BTreeMap<String, Gathered>,
}

pub(crate) fn validate_descriptor(
    descriptor: &Descriptor,
    kind: PluginKind,
) -> Result<(), RequestError> {
    descriptor_refusal(descriptor, kind)
        .map_err(|refusal| RequestError::InvalidDescriptor(refusal.message))
}

pub(crate) fn descriptor_refusal(descriptor: &Descriptor, kind: PluginKind) -> Result<(), Refusal> {
    if descriptor.id.is_empty() {
        return Err(Refusal::at(&["id"], "empty id"));
    }
    if descriptor.outputs.is_empty() || descriptor.outputs.len() > MAX_EXTRACTOR_OUTPUTS {
        return Err(Refusal::at(&["outputs"], "needs 1 to 32 outputs"));
    }
    let mut names = HashSet::new();
    for (index, output) in descriptor.outputs.iter().enumerate() {
        let at = |field: Option<&str>, message: String| match field {
            Some(field) => Refusal::at(
                &[
                    PlaceStep::from("outputs"),
                    index.into(),
                    PlaceStep::from(field),
                ],
                message,
            ),
            None => Refusal::at(&[PlaceStep::from("outputs"), index.into()], message),
        };
        output_refusal(output, kind, &mut names).map_err(|(field, message)| at(field, message))?;
    }
    if descriptor.input.from().is_empty() {
        return Err(Refusal::at(&["input", "from"], "reads no input"));
    }
    match &descriptor.input {
        InputSpec::Video { max_size, .. } if *max_size == 0 => {
            Err(Refusal::at(&["input", "max_size"], "max_size is zero"))
        }
        InputSpec::Audio {
            block_frames,
            sample_rate,
            ..
        } if !BLOCK_FRAMES_RANGE.contains(block_frames)
            || sample_rate.is_some_and(|rate| !alpha2_model::SAMPLE_RATE_RANGE.contains(&rate)) =>
        {
            Err(Refusal::at(
                &["input"],
                "block_frames or sample_rate out of range",
            ))
        }
        _ => Ok(()),
    }
}

fn output_refusal<'a>(
    output: &'a OutputSpec,
    kind: PluginKind,
    names: &mut HashSet<&'a str>,
) -> Result<(), (Option<&'static str>, String)> {
    let refused = |field: Option<&'static str>, message: &str| Err((field, message.to_owned()));
    let name = output.name();
    if name.is_empty() || !names.insert(name) {
        return refused(Some("name"), "an output name is empty or repeated");
    }
    if output
        .label()
        .is_some_and(|label| !plain_text(label, 1, MAX_OUTPUT_LABEL_CHARS))
        || output
            .description()
            .is_some_and(|description| !plain_text(description, 0, MAX_OUTPUT_DESCRIPTION_CHARS))
    {
        return Err((
            None,
            format!(
                "output {name}: label is not 1 to {MAX_OUTPUT_LABEL_CHARS} characters, \
                 description is longer than {MAX_OUTPUT_DESCRIPTION_CHARS}, or either has a \
                 control character"
            ),
        ));
    }
    match (kind, output) {
        (PluginKind::Extractor, OutputSpec::Data(data)) => {
            let sampled = matches!(data.kind, DataKind::Points | DataKind::Scalars);
            if sampled == data.channels.is_empty() {
                return refused(
                    Some("channels"),
                    "points and scalars outputs need channels; others take none",
                );
            }
            if data.channels.len() > alpha2_model::MAX_DATA_CHANNELS {
                return refused(Some("channels"), "an output has too many channels");
            }
            let mut channels = HashSet::new();
            if data.channels.iter().any(|channel| {
                channel.is_empty()
                    || channel.len() > alpha2_model::MAX_DATA_LABEL_BYTES
                    || !channels.insert(channel)
            }) {
                return refused(
                    Some("channels"),
                    "a channel name is empty, too long or repeated",
                );
            }
            if data.interpolation.is_some() && data.kind.arity().is_none() {
                return refused(
                    Some("interpolation"),
                    "only sampled outputs take an interpolation",
                );
            }
        }
        (PluginKind::Extractor, OutputSpec::Audio { .. } | OutputSpec::VideoMatte { .. }) => {
            return Err((
                Some("kind"),
                format!("output {name}: extractor plugins cannot declare media outputs"),
            ));
        }
        (PluginKind::Processor, OutputSpec::Data(_)) => {
            return Err((
                Some("kind"),
                format!("output {name}: processor plugins cannot declare data outputs"),
            ));
        }
        (PluginKind::Processor, OutputSpec::Audio { sample_rate, .. }) => {
            if sample_rate.is_some_and(|rate| !alpha2_model::SAMPLE_RATE_RANGE.contains(&rate)) {
                return Err((
                    Some("sample_rate"),
                    format!("output {name}: sample_rate out of range"),
                ));
            }
        }
        (PluginKind::Processor, OutputSpec::VideoMatte { max_size, .. }) => {
            if *max_size == Some(0) {
                return Err((Some("max_size"), format!("output {name}: max_size is zero")));
            }
        }
    }
    Ok(())
}

impl InputStepper {
    #[allow(clippy::too_many_lines)]
    pub(crate) fn new(
        project: &Project,
        descriptor: &Descriptor,
        read: &RequestInput,
    ) -> Result<(Self, Option<SourceId>), RequestError> {
        if !descriptor.input.from().contains(&read.from) {
            return Err(RequestError::InvalidInput(
                "the descriptor does not read this input".to_owned(),
            ));
        }
        let range = read.range;
        if range.is_empty() || range.start().ticks() < 0 {
            return Err(RequestError::InvalidRange);
        }
        if read.passes.len() > MAX_EXTRACTOR_PASSES
            || read.passes.iter().any(|pass| !range.contains(pass.start))
        {
            return Err(RequestError::InvalidRange);
        }
        let (source, duration) = match read.from {
            InputFrom::Source => {
                let id = read.source_id.as_ref().ok_or_else(|| {
                    RequestError::InvalidInput("source input needs source_id".to_owned())
                })?;
                let source = project
                    .sources
                    .iter()
                    .find(|source| &source.id == id)
                    .ok_or_else(|| RequestError::InvalidInput(format!("unknown source {id}")))?;
                let fits = match &descriptor.input {
                    InputSpec::Video { .. } => {
                        matches!(source.kind, MediaKind::Video | MediaKind::Image)
                    }
                    InputSpec::Audio { .. } => source.kind == MediaKind::Audio || source.has_audio,
                };
                if !fits {
                    return Err(RequestError::InvalidInput(format!(
                        "source {id} cannot feed this input"
                    )));
                }
                let duration = source
                    .fingerprint
                    .as_ref()
                    .and_then(|fingerprint| fingerprint.duration_ticks);
                if let Some(duration) = duration
                    && range.end() > duration
                {
                    return Err(RequestError::RangePastSource(duration.ticks()));
                }
                (Some(id.clone()), duration)
            }
            InputFrom::Timeline => {
                if read.source_id.is_some() {
                    return Err(RequestError::InvalidInput(
                        "timeline input takes no source_id".to_owned(),
                    ));
                }
                (None, None)
            }
        };
        let input = match (&descriptor.input, source.clone()) {
            (
                InputSpec::Video {
                    format, max_size, ..
                },
                source,
            ) => {
                if read.stream.is_some()
                    || read.sample_rate.is_some()
                    || read.channels.is_some()
                    || read.node.is_some()
                    || read.tap.is_some()
                {
                    return Err(RequestError::InvalidInput(
                        "video input takes no audio fields".to_owned(),
                    ));
                }
                let size = read.size.unwrap_or(*max_size);
                if size == 0 || size > *max_size {
                    return Err(RequestError::InvalidSize);
                }
                match source {
                    Some(source) => Input::SourceVideo {
                        source,
                        size,
                        format: *format,
                        grid: read.frame_rate,
                    },
                    None => Input::TimelineVideo {
                        size,
                        format: *format,
                        rate: read.frame_rate.unwrap_or(project.settings.frame_rate),
                    },
                }
            }
            (
                InputSpec::Audio {
                    sample_rate,
                    channels,
                    block_frames,
                    ..
                },
                source,
            ) => {
                if read.size.is_some() || read.frame_rate.is_some() {
                    return Err(RequestError::InvalidInput(
                        "audio input takes no video fields".to_owned(),
                    ));
                }
                let rate = match (sample_rate, read.sample_rate) {
                    (Some(fixed), Some(asked)) if *fixed != asked => {
                        return Err(RequestError::InvalidAudio);
                    }
                    (Some(fixed), _) => *fixed,
                    (None, Some(asked)) => asked,
                    (None, None) => project.settings.sample_rate,
                };
                if !alpha2_model::SAMPLE_RATE_RANGE.contains(&rate) {
                    return Err(RequestError::InvalidAudio);
                }
                let layout = match (channels, read.channels) {
                    (Some(fixed), Some(asked)) if *fixed != asked => {
                        return Err(RequestError::InvalidAudio);
                    }
                    (Some(fixed), _) => *fixed,
                    (None, Some(asked)) => asked,
                    (None, None) => AudioChannels::Mono,
                };
                if let Some(source) = source {
                    if read.node.is_some() || read.tap.is_some() {
                        return Err(RequestError::InvalidInput(
                            "source input takes no node or tap".to_owned(),
                        ));
                    }
                    Input::SourceAudio {
                        source,
                        stream: read.stream,
                        rate,
                        channels: layout,
                        block: *block_frames,
                    }
                } else {
                    if read.stream.is_some() {
                        return Err(RequestError::InvalidInput(
                            "timeline input takes no stream".to_owned(),
                        ));
                    }
                    Input::TimelineAudio {
                        rate,
                        channels: layout,
                        block: *block_frames,
                        tap: tap_of_a_node_the_project_has(project, read)?,
                    }
                }
            }
        };
        let passes = if read.passes.is_empty() {
            vec![Pass {
                start: range.start(),
                direction: Direction::Forward,
            }]
        } else {
            read.passes.clone()
        };
        let mut stepper = Self {
            input,
            range,
            ends_with_source: duration == Some(range.end()),
            from: read.from,
            progress: Vec::new(),
            passes,
            phase: Phase::BeforePass(0),
            delivered: None,
            passed_over: None,
            delivered_audio: None,
            shown_from: HashMap::new(),
            delivered_speakers: None,
        };
        stepper.progress = (0..stepper.passes.len())
            .map(|pass| PassProgress {
                completed: 0,
                total: stepper.pass_total(pass),
                span: stepper.pass_span(pass),
                covered: 0,
            })
            .collect();
        Ok((stepper, source))
    }

    pub(crate) fn context(
        &self,
        params: &serde_json::Map<String, serde_json::Value>,
    ) -> RunContext {
        let (video, audio, frame_rate) = match &self.input {
            Input::SourceVideo {
                size, format, grid, ..
            } => (Some((*size, *format)), None, *grid),
            Input::TimelineVideo { size, format, rate } => {
                (Some((*size, *format)), None, Some(*rate))
            }
            Input::SourceAudio {
                rate,
                channels,
                block,
                ..
            }
            | Input::TimelineAudio {
                rate,
                channels,
                block,
                ..
            } => (None, Some((*rate, *channels, *block)), None),
        };
        RunContext {
            params: params.clone(),
            range: self.range,
            passes: self.passes.clone(),
            from: self.from,
            video,
            audio,
            frame_rate,
            gpu: None,
        }
    }

    pub(crate) fn progress(&self) -> &[PassProgress] {
        &self.progress
    }

    pub(crate) fn stage(&self) -> (Stage, usize) {
        match &self.phase {
            Phase::BeforePass(_) => (Stage::Begin, 0),
            Phase::Running(cursor) | Phase::Waiting(cursor, _) | Phase::Delivering(cursor, _) => {
                (Stage::Pass, cursor.pass)
            }
            Phase::Done | Phase::Finished => (Stage::End, self.passes.len().saturating_sub(1)),
        }
    }

    pub(crate) const fn range(&self) -> TimeRange {
        self.range
    }

    pub(crate) const fn is_video(&self) -> bool {
        matches!(
            self.input,
            Input::SourceVideo { .. } | Input::TimelineVideo { .. }
        )
    }

    pub(crate) fn in_pass(&self) -> Result<Option<usize>, &'static str> {
        match &self.phase {
            Phase::Running(cursor) | Phase::Waiting(cursor, _) | Phase::Delivering(cursor, _) => {
                Ok(Some(cursor.pass))
            }
            Phase::Done => Ok(None),
            Phase::BeforePass(_) | Phase::Finished => Err("no input has been delivered"),
        }
    }

    pub(crate) fn pass_direction(&self, pass: usize) -> Direction {
        self.passes[pass].direction
    }

    pub(crate) const fn delivered(&self) -> Option<MediaTime> {
        self.delivered
    }

    pub(crate) const fn delivered_audio(&self) -> Option<(i64, i64, u32)> {
        self.delivered_audio
    }

    pub(crate) fn delivered_frame(&self, pts: MediaTime) -> bool {
        self.shown_from.contains_key(&pts)
    }

    pub(crate) const fn delivered_speakers(&self) -> Option<&SpeakerLayout> {
        self.delivered_speakers.as_ref()
    }

    pub(crate) const fn is_done(&self) -> bool {
        matches!(self.phase, Phase::Done)
    }

    pub(crate) fn mark_finished(&mut self) {
        self.phase = Phase::Finished;
    }

    pub(crate) const fn wanted_audio_rate(&self) -> Option<u32> {
        match &self.phase {
            Phase::Waiting(
                _,
                Need::SourceAudio { rate, .. } | Need::TimelineAudio { rate, .. },
            ) => Some(*rate),
            _ => None,
        }
    }

    pub(crate) fn sample_span(&self, rate: u32) -> (i64, i64) {
        let range = self.range();
        let first = samples_ceil(range.start(), rate);
        let last = if self.ends_with_source {
            samples_nearest(range.end(), rate)
        } else {
            samples_ceil(range.end(), rate)
        };
        (first, last.max(first))
    }

    fn pass_total(&self, pass: usize) -> Option<u64> {
        let Pass { start, direction } = self.passes[pass];
        match &self.input {
            Input::SourceVideo { grid: None, .. } => None,
            Input::SourceVideo {
                grid: Some(rate), ..
            }
            | Input::TimelineVideo { rate, .. } => {
                let (first, last) = timeline_frames(self.range(), *rate)?;
                let at = start_frame(start, *rate, first, last)?;
                let count = match direction {
                    Direction::Forward => last - at,
                    Direction::Backward => at - first + 1,
                };
                u64::try_from(count).ok()
            }
            Input::SourceAudio { rate, block, .. } | Input::TimelineAudio { rate, block, .. } => {
                let (first, last) = self.sample_span(*rate);
                let at = samples_ceil(start, *rate).clamp(first, last);
                let span = match direction {
                    Direction::Forward => last - at,
                    Direction::Backward => at - first,
                };
                u64::try_from(span)
                    .ok()
                    .map(|span| span.div_ceil(u64::from(*block)))
            }
        }
    }

    fn pass_span(&self, pass: usize) -> u64 {
        let Pass { start, direction } = self.passes[pass];
        let range = self.range();
        let ticks = match direction {
            Direction::Forward => range.end().ticks() - start.ticks(),
            Direction::Backward => start.ticks() - range.start().ticks(),
        };
        u64::try_from(ticks).unwrap_or(0)
    }

    fn covered_by(&self, pass: usize) -> u64 {
        let Some(bound) = self.delivered else {
            return 0;
        };
        let Pass { start, direction } = self.passes[pass];
        let ticks = match direction {
            Direction::Forward => bound.ticks().saturating_sub(start.ticks()),
            Direction::Backward => start.ticks().saturating_sub(bound.ticks()),
        };
        u64::try_from(ticks)
            .unwrap_or(0)
            .min(self.progress[pass].span)
    }

    pub(crate) fn next(&mut self) -> Step {
        loop {
            match std::mem::replace(&mut self.phase, Phase::Done) {
                Phase::BeforePass(pass) if pass >= self.passes.len() => {
                    self.phase = Phase::Done;
                    self.delivered = None;
                    self.delivered_audio = None;
                    return Step::Done;
                }
                Phase::BeforePass(pass) => {
                    self.phase = Phase::Running(Cursor {
                        pass,
                        position: None,
                    });
                    self.delivered = None;
                    self.passed_over = None;
                    self.delivered_audio = None;
                    return Step::PassBoundary {
                        pass,
                        direction: self.passes[pass].direction,
                    };
                }
                Phase::Running(cursor) => {
                    if let Some(need) = self.need_at(cursor) {
                        self.phase = Phase::Waiting(cursor, need.clone());
                        return Step::Need(need);
                    }
                    let ended = &mut self.progress[cursor.pass];
                    ended.covered = ended.span;
                    self.phase = Phase::BeforePass(cursor.pass + 1);
                }
                Phase::Waiting(cursor, need) => {
                    self.phase = Phase::Waiting(cursor, need.clone());
                    return Step::Need(need);
                }
                Phase::Delivering(cursor, delivery) => {
                    let covered = self.covered_by(cursor.pass);
                    let progress = &mut self.progress[cursor.pass];
                    progress.completed += 1;
                    progress.covered = progress.covered.max(covered);
                    self.phase = Phase::Running(cursor);
                    return Step::Deliver(delivery);
                }
                Phase::Done => {
                    self.phase = Phase::Done;
                    return Step::Done;
                }
                Phase::Finished => {
                    self.phase = Phase::Finished;
                    return Step::Done;
                }
            }
        }
    }

    fn grid_time(&self, cursor: Cursor, rate: FrameRate) -> Option<MediaTime> {
        let Pass { start, .. } = self.passes[cursor.pass];
        let (first, last) = timeline_frames(self.range(), rate)?;
        let frame = match cursor.position {
            Some(frame) => frame,
            None => start_frame(start, rate, first, last)?,
        };
        if frame < first || frame >= last {
            return None;
        }
        rate.frame_start(frame)
    }

    fn need_at(&self, cursor: Cursor) -> Option<Need> {
        let Pass { start, direction } = self.passes[cursor.pass];
        match &self.input {
            Input::SourceVideo {
                source,
                size,
                format,
                grid: Some(rate),
            } => Some(Need::SourceFrame {
                source: source.clone(),
                from: FrameFrom::Start(self.grid_time(cursor, *rate)?),
                direction,
                size: *size,
                format: *format,
            }),
            Input::SourceVideo {
                source,
                size,
                format,
                grid: None,
            } => {
                if cursor.position == Some(i64::MIN) {
                    return None;
                }
                let from = cursor.position.map_or(FrameFrom::Start(start), |pts| {
                    FrameFrom::After(MediaTime(pts))
                });
                Some(Need::SourceFrame {
                    source: source.clone(),
                    from,
                    direction,
                    size: *size,
                    format: *format,
                })
            }
            Input::TimelineVideo { size, format, rate } => {
                let (first, last) = timeline_frames(self.range(), *rate)?;
                let frame = match cursor.position {
                    Some(frame) => frame,
                    None => start_frame(start, *rate, first, last)?,
                };
                if frame < first || frame >= last {
                    return None;
                }
                Some(Need::TimelineFrame {
                    time: rate.frame_start(frame)?,
                    size: *size,
                    format: *format,
                })
            }
            Input::SourceAudio {
                rate,
                block,
                channels,
                ..
            }
            | Input::TimelineAudio {
                rate,
                block,
                channels,
                ..
            } => {
                let (first, last) = self.sample_span(*rate);
                let at = cursor
                    .position
                    .unwrap_or_else(|| samples_ceil(start, *rate).clamp(first, last));
                let block = i64::from(*block);
                let (start_sample, end_sample) = match direction {
                    Direction::Forward => (at, (at + block).min(last)),
                    Direction::Backward => ((at - block).max(first), at),
                };
                if start_sample >= end_sample {
                    return None;
                }
                let frames = u32::try_from(end_sample - start_sample).ok()?;
                Some(match &self.input {
                    Input::SourceAudio { source, stream, .. } => Need::SourceAudio {
                        source: source.clone(),
                        stream: *stream,
                        start_sample,
                        frames,
                        rate: *rate,
                        channels: *channels,
                    },
                    Input::TimelineAudio { tap, .. } => Need::TimelineAudio {
                        start_sample,
                        frames,
                        rate: *rate,
                        channels: *channels,
                        tap: tap.clone(),
                    },
                    Input::SourceVideo { .. } | Input::TimelineVideo { .. } => {
                        unreachable!("matched an audio input")
                    }
                })
            }
        }
    }

    pub(crate) fn supply_video(&mut self, frame: SuppliedFrame) -> Result<(), SessionError> {
        self.supply_frame(frame, Placement::Bytes)
    }

    pub(crate) fn supply_placed_video(&mut self, frame: SuppliedFrame) -> Result<(), SessionError> {
        self.supply_frame(frame, Placement::Placed)
    }

    pub(crate) fn supply_video_into(
        &mut self,
        frame: SuppliedFrame,
        buffer: &mut [u8],
    ) -> Result<(), SessionError> {
        self.supply_frame(frame, Placement::Into(buffer))
    }

    fn supply_frame(
        &mut self,
        frame: SuppliedFrame,
        placement: Placement<'_>,
    ) -> Result<(), SessionError> {
        let Phase::Waiting(cursor, need) = &self.phase else {
            return Err(SessionError::UnexpectedSupply(
                "no frame is asked for".to_owned(),
            ));
        };
        let (cursor, need) = (*cursor, need.clone());
        let (size, format, expected_pts, from) = match &need {
            Need::SourceFrame {
                size, format, from, ..
            } => (*size, *format, None, Some(*from)),
            Need::TimelineFrame { time, size, format } => (*size, *format, Some(*time), None),
            _ => {
                return Err(SessionError::UnexpectedSupply(
                    "audio is asked for".to_owned(),
                ));
            }
        };
        frame_fits(&frame, size, format, &placement)?;
        if expected_pts.is_some_and(|time| time != frame.pts) {
            return Err(SessionError::UnexpectedSupply(
                "the frame is not the asked time".to_owned(),
            ));
        }
        if frame.shown_from > frame.pts {
            return Err(SessionError::UnexpectedSupply(
                "the frame is shown only after its own time".to_owned(),
            ));
        }
        let Pass { direction, .. } = self.passes[cursor.pass];
        if let Some(FrameFrom::After(previous)) = from {
            let ordered = match direction {
                Direction::Forward => frame.pts > previous,
                Direction::Backward => frame.pts < previous,
            };
            if !ordered {
                return Err(SessionError::UnexpectedSupply(
                    "the frame does not follow the last in the pass direction".to_owned(),
                ));
            }
        }
        let (deliver, next) = self.placement(frame.pts, from, direction);
        if !deliver {
            self.passed_over = Some(frame.pts);
            self.phase = Phase::Running(Cursor {
                pass: cursor.pass,
                position: next,
            });
            return Ok(());
        }
        self.delivered = Some(frame.pts);
        self.shown_from.insert(frame.pts, frame.shown_from);
        let bytes = match (placement, format) {
            (Placement::Placed, _) => Vec::new(),
            (Placement::Into(buffer), VideoFormat::Rgba8) => {
                buffer.copy_from_slice(&frame.rgba);
                Vec::new()
            }
            (Placement::Into(buffer), VideoFormat::Luma8) => {
                luma8_into(&frame.rgba, buffer);
                Vec::new()
            }
            (Placement::Bytes, VideoFormat::Rgba8) => frame.rgba,
            (Placement::Bytes, VideoFormat::Luma8) => luma8_from_rgba8(&frame.rgba),
        };
        let delivery = Delivery::Video(VideoInput {
            time: frame.pts,
            width: frame.width,
            height: frame.height,
            format,
            bytes,
        });
        self.phase = Phase::Delivering(
            Cursor {
                pass: cursor.pass,
                position: next,
            },
            delivery,
        );
        Ok(())
    }

    fn placement(
        &self,
        pts: MediaTime,
        from: Option<FrameFrom>,
        direction: Direction,
    ) -> (bool, Option<i64>) {
        let range = self.range();
        match &self.input {
            Input::SourceVideo {
                grid: Some(rate), ..
            } => match from {
                Some(FrameFrom::Start(time))
                    if pts >= range.end()
                        && direction == Direction::Backward
                        && self.passed_over != Some(pts) =>
                {
                    (
                        false,
                        next_grid_frame(*rate, time, pts, direction).or(Some(i64::MIN)),
                    )
                }
                _ if pts >= range.end() => (false, Some(i64::MIN)),
                Some(FrameFrom::Start(time)) => (
                    self.delivered != Some(pts),
                    next_grid_frame(*rate, time, pts, direction).or(Some(i64::MIN)),
                ),
                _ => unreachable!("a grid need starts at its grid time"),
            },
            Input::SourceVideo { .. } => match direction {
                Direction::Forward => {
                    if pts >= range.end() {
                        (false, Some(i64::MIN))
                    } else {
                        (true, Some(pts.ticks()))
                    }
                }
                Direction::Backward => {
                    let last = pts <= range.start();
                    let next = if last { i64::MIN } else { pts.ticks() };
                    (pts < range.end(), Some(next))
                }
            },
            Input::TimelineVideo { rate, .. } => {
                let frame_index = rate.frame_at_or_before(pts);
                let step = match direction {
                    Direction::Forward => 1,
                    Direction::Backward => -1,
                };
                (true, frame_index.map(|index| index + step))
            }
            _ => unreachable!("a frame need comes only from video input"),
        }
    }

    pub(crate) fn supply_end(&mut self) -> Result<(), SessionError> {
        match &self.phase {
            Phase::Waiting(cursor, Need::SourceFrame { .. }) => {
                self.phase = Phase::Running(Cursor {
                    pass: cursor.pass,
                    position: Some(i64::MIN),
                });
                Ok(())
            }
            _ => Err(SessionError::UnexpectedSupply(
                "no source frame is asked for".to_owned(),
            )),
        }
    }

    pub(crate) fn supply_audio(&mut self, block: SuppliedAudio) -> Result<(), SessionError> {
        let Phase::Waiting(cursor, need) = &self.phase else {
            return Err(SessionError::UnexpectedSupply(
                "no audio is asked for".to_owned(),
            ));
        };
        let (cursor, need) = (*cursor, need.clone());
        let (Need::SourceAudio {
            start_sample,
            frames,
            rate,
            channels,
            ..
        }
        | Need::TimelineAudio {
            start_sample,
            frames,
            rate,
            channels,
            ..
        }) = need
        else {
            return Err(SessionError::UnexpectedSupply(
                "a frame is asked for".to_owned(),
            ));
        };
        if channels == AudioChannels::Mono && block.channels() != 1 {
            return Err(SessionError::UnexpectedSupply(
                "the block's channel count does not answer the need".to_owned(),
            ));
        }
        if block.samples.len() != block.speakers.channels() * usize::try_from(frames).unwrap_or(0) {
            return Err(SessionError::UnexpectedSupply(
                "the block is not channels * frames samples".to_owned(),
            ));
        }
        if block.samples.iter().any(|sample| !sample.is_finite()) {
            return Err(SessionError::UnexpectedSupply(
                "the block holds a sample that is not finite".to_owned(),
            ));
        }
        let end_sample = start_sample + i64::from(frames);
        let direction = self.passes[cursor.pass].direction;
        self.delivered = Some(MediaTime(match direction {
            Direction::Forward => samples_to_ticks_ceil(end_sample, rate),
            Direction::Backward => alpha2_media::sample_ticks_floor(start_sample, rate),
        }));
        self.delivered_audio = Some((start_sample, end_sample, rate));
        self.delivered_speakers.get_or_insert(block.speakers);
        let next = match direction {
            Direction::Forward => end_sample,
            Direction::Backward => start_sample,
        };
        let delivery = Delivery::Audio(AudioInput {
            start_sample,
            start: MediaTime(alpha2_media::sample_ticks_floor(start_sample, rate)),
            frames,
            rate,
            channels: block.channels(),
            samples: block.samples,
        });
        self.phase = Phase::Delivering(
            Cursor {
                pass: cursor.pass,
                position: Some(next),
            },
            delivery,
        );
        Ok(())
    }
}

impl ExtractSession {
    /// Starts a run of the extractor `descriptor` describes, as `request` asks, over `project`.
    ///
    /// # Errors
    /// [`RequestError`] when the descriptor or request breaks a rule.
    pub fn new(
        project: &Project,
        descriptor: &Descriptor,
        request: ExtractRequest,
    ) -> Result<Self, RequestError> {
        validate_descriptor(descriptor, PluginKind::Extractor)?;
        if request.extractor != descriptor.id || request.version != descriptor.version {
            return Err(RequestError::WrongExtractor);
        }
        if let Some(why) = params_problem(&descriptor.params_schema, &request.params) {
            return Err(RequestError::InvalidParams(why));
        }
        let (stepper, source) = InputStepper::new(project, descriptor, &request.input)?;
        let mut ids = HashSet::new();
        for (name, id) in &request.outputs {
            if !descriptor
                .outputs
                .iter()
                .any(|output| output.name() == name)
            {
                return Err(RequestError::InvalidOutputs(format!(
                    "undeclared output {name}"
                )));
            }
            if !ids.insert(id) {
                return Err(RequestError::InvalidOutputs(format!(
                    "data set id {id} repeated"
                )));
            }
        }
        let anchor = source.map_or(DataAnchor::Timeline, |source_id| DataAnchor::Source {
            source_id,
        });
        Ok(Self {
            descriptor: descriptor.clone(),
            request,
            stepper,
            anchor,
            last_time: BTreeMap::new(),
            gathered: BTreeMap::new(),
        })
    }

    /// The run's context, for the extractor's `begin`.
    #[must_use]
    pub fn context(&self) -> RunContext {
        self.stepper.context(&self.request.params)
    }

    /// The descriptor the session runs.
    #[must_use]
    pub const fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    /// The request the session runs.
    #[must_use]
    pub const fn request(&self) -> &ExtractRequest {
        &self.request
    }

    /// Each pass's deliveries and how much of its span it has read.
    #[must_use]
    pub fn progress(&self) -> &[PassProgress] {
        self.stepper.progress()
    }

    /// The stage the run is in and the pass that concerns: the first before any pass has begun,
    /// the last once all have ended.
    #[must_use]
    pub fn stage(&self) -> (Stage, usize) {
        self.stepper.stage()
    }

    /// The next step. Calling it again before supplying an outstanding need repeats the need.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Step {
        let step = self.stepper.next();
        if matches!(step, Step::PassBoundary { .. } | Step::Done) {
            self.last_time.clear();
        }
        step
    }

    /// Answers an outstanding frame need.
    ///
    /// # Errors
    /// [`SessionError::UnexpectedSupply`] when no frame is asked for, or the frame's size, buffer
    /// or pts does not answer the need.
    pub fn supply_video(&mut self, frame: SuppliedFrame) -> Result<(), SessionError> {
        self.stepper.supply_video(frame)
    }

    /// Answers an outstanding RGBA frame need with a frame whose pixels the supplier wrote into
    /// the extractor's [`crate::extract::Extractor::frame_buffer`]: its `rgba` is empty, and so
    /// is the delivered [`VideoInput::bytes`].
    ///
    /// # Errors
    /// As [`Self::supply_video`], and when the need is not for RGBA frames.
    pub fn supply_placed_video(&mut self, frame: SuppliedFrame) -> Result<(), SessionError> {
        self.stepper.supply_placed_video(frame)
    }

    /// Answers an outstanding frame need, writing the delivered pixels (RGBA, or their luma)
    /// into `buffer`, which holds exactly their bytes; the delivered [`VideoInput::bytes`] is
    /// then empty.
    ///
    /// # Errors
    /// As [`Self::supply_video`], and when `buffer` has another length.
    pub fn supply_video_into(
        &mut self,
        frame: SuppliedFrame,
        buffer: &mut [u8],
    ) -> Result<(), SessionError> {
        self.stepper.supply_video_into(frame, buffer)
    }

    /// Answers an outstanding source-frame need: no such frame exists, so the pass ends.
    ///
    /// # Errors
    /// [`SessionError::UnexpectedSupply`] when no source frame is asked for.
    pub fn supply_end(&mut self) -> Result<(), SessionError> {
        self.stepper.supply_end()
    }

    /// Answers an outstanding audio need with exactly the asked frames.
    ///
    /// # Errors
    /// [`SessionError::UnexpectedSupply`] when no audio is asked for, or the block's channel
    /// count or length does not answer the need.
    pub fn supply_audio(&mut self, block: SuppliedAudio) -> Result<(), SessionError> {
        self.stepper.supply_audio(block)
    }

    /// Validates and records emits; on a refusal nothing of `emits` is recorded.
    ///
    /// During a pass, times lie inside the range (or are a delivered frame's pts), go no further
    /// than what the pass has delivered, and move in the pass direction per output. After
    /// [`Step::Done`] any time inside the range is accepted. A requested output holds at most
    /// [`OutputSpec::max_items`]; emits to a declared output the request does not name are
    /// checked and dropped.
    ///
    /// # Errors
    /// [`SessionError::InvalidEmit`] naming the first offending emit and the rule.
    pub fn emit(&mut self, emits: &[Emit]) -> Result<(), SessionError> {
        let mut last = self.last_time.clone();
        let mut added = BTreeMap::<&str, usize>::new();
        for (index, emit) in emits.iter().enumerate() {
            let invalid = |reason| SessionError::InvalidEmit { index, reason };
            self.check_emit(emit, &mut last).map_err(invalid)?;
            let name = emit.output();
            if !self.request.outputs.contains_key(name) {
                continue;
            }
            let count = added.entry(name).or_default();
            *count += 1;
            let held = self.gathered.get(name).map_or(0, Gathered::len);
            if let Some(output) = self.output(name)
                && held + *count > output.max_items()
            {
                return Err(invalid(over_limit(output)));
            }
        }
        self.last_time = last;
        for emit in emits {
            if !self.request.outputs.contains_key(emit.output()) {
                continue;
            }
            let gathered = self.gathered.entry(emit.output().to_owned()).or_default();
            match emit {
                Emit::Sample { time, values, .. } => gathered.samples.push((*time, values.clone())),
                Emit::Word { word, .. } => gathered.words.push(word.clone()),
                Emit::Interval { interval, .. } => gathered.intervals.push(interval.clone()),
            }
        }
        Ok(())
    }

    fn output(&self, name: &str) -> Option<&DataOutputSpec> {
        self.descriptor
            .outputs
            .iter()
            .find(|output| output.name() == name)
            .and_then(OutputSpec::as_data)
    }

    #[allow(clippy::too_many_lines)]
    fn check_emit(
        &self,
        emit: &Emit,
        latest: &mut BTreeMap<String, MediaTime>,
    ) -> Result<(), String> {
        let output = self
            .output(emit.output())
            .ok_or_else(|| format!("undeclared output {}", emit.output()))?;
        let range = self.stepper.range();
        let in_pass = self.stepper.in_pass().map_err(str::to_owned)?;
        let direction = in_pass.map(|pass| self.stepper.pass_direction(pass));
        let delivered = self.stepper.delivered();
        if in_pass.is_some() && delivered.is_none() {
            return Err("nothing has been delivered in this pass".to_owned());
        }
        let reached = |time: MediaTime| match (direction, delivered) {
            (Some(Direction::Forward), Some(bound)) => time <= bound,
            (Some(Direction::Backward), Some(bound)) => time >= bound,
            _ => true,
        };
        let (time, key) = match emit {
            Emit::Sample { time, values, .. } => {
                if output.kind.arity().is_none() {
                    return Err(format!(
                        "output {} takes {} items, not samples",
                        output.name, output.kind
                    ));
                }
                if values.len() != output.sample_width() {
                    return Err(format!(
                        "output {} takes {} numbers a sample",
                        output.name,
                        output.sample_width()
                    ));
                }
                let arity = output.kind.arity().unwrap_or(1);
                for (group, chunk) in values.chunks(arity).enumerate() {
                    let lost = chunk[0].is_none();
                    for (component, value) in chunk.iter().enumerate() {
                        let ok = match value {
                            None => lost,
                            Some(number) => {
                                !lost
                                    && alpha2_model::value_in_bounds(
                                        output.kind,
                                        component,
                                        *number,
                                    )
                            }
                        };
                        if !ok {
                            return Err(format!(
                                "value {} is lost in part, not finite or out of bounds",
                                group * arity + component
                            ));
                        }
                    }
                }
                let inside = (range.contains(*time) || self.stepper.delivered_frame(*time))
                    && time.ticks() >= 0;
                if !inside {
                    return Err("the time is outside the range".to_owned());
                }
                if !reached(*time) {
                    return Err("the time is beyond what this pass has delivered".to_owned());
                }
                (*time, true)
            }
            Emit::Word { word, .. } => {
                if output.kind != DataKind::Words {
                    return Err(format!("output {} takes no words", output.name));
                }
                if !alpha2_model::valid_word(word) {
                    return Err(
                        "the word is empty, too long, names an invalid speaker, or does not end after it starts"
                            .to_owned(),
                    );
                }
                if word.start < range.start() || word.end > range.end() {
                    return Err("the word lies outside the range".to_owned());
                }
                if !reached(word.start) || !reached(word.end) {
                    return Err("the word is beyond what this pass has delivered".to_owned());
                }
                (word.start, false)
            }
            Emit::Interval { interval, .. } => {
                if output.kind != DataKind::Intervals {
                    return Err(format!("output {} takes no intervals", output.name));
                }
                if !alpha2_model::valid_interval(interval) {
                    return Err(
                        "the interval ends before it starts, or its label or score breaks a limit"
                            .to_owned(),
                    );
                }
                if interval.start < range.start() || interval.end > range.end() {
                    return Err("the interval lies outside the range".to_owned());
                }
                if !reached(interval.start) || !reached(interval.end) {
                    return Err("the interval is beyond what this pass has delivered".to_owned());
                }
                (interval.start, false)
            }
        };
        if let Some(direction) = direction
            && let Some(previous) = latest.get(&output.name)
        {
            // Samples move strictly; items by their starts, ties allowed.
            let ordered = match (direction, key) {
                (Direction::Forward, true) => time > *previous,
                (Direction::Backward, true) => time < *previous,
                (Direction::Forward, false) => time >= *previous,
                (Direction::Backward, false) => time <= *previous,
            };
            if !ordered {
                return Err("times do not move in the pass direction".to_owned());
            }
        }
        if direction.is_some() {
            latest.insert(output.name.clone(), time);
        }
        Ok(())
    }

    /// The recorded outputs as data sets, sorted by output name: merged across passes, their
    /// items in time order, with `made_by` set and `made_from` left for the surface helper.
    ///
    /// # Errors
    /// [`SessionError::InvalidResult`] before [`Step::Done`], for a time emitted twice, or for a
    /// set that breaks a data limit.
    pub fn finish(&mut self) -> Result<Vec<DataSet>, SessionError> {
        if !self.stepper.is_done() {
            return Err(SessionError::InvalidResult(
                "the run is not done".to_owned(),
            ));
        }
        self.stepper.mark_finished();
        let made_by = MadeBy {
            extractor: self.descriptor.id.clone(),
            version: self.descriptor.version,
            params: self.request.params.clone(),
            plugin: None,
        };
        let mut sets = Vec::new();
        for (name, id) in &self.request.outputs {
            let output = self
                .output(name)
                .cloned()
                .ok_or_else(|| SessionError::InvalidResult(format!("undeclared output {name}")))?;
            let gathered = self.gathered.remove(name).unwrap_or_default();
            let values = self.values_of(&output, id, gathered)?;
            let set = DataSet {
                id: id.clone(),
                anchor: self.anchor.clone(),
                values,
                made_by: Some(made_by.clone()),
                made_from: None,
            };
            set.validate().map_err(|problem| {
                SessionError::InvalidResult(format!("data set {id} {problem}"))
            })?;
            sets.push(set);
        }
        Ok(sets)
    }

    fn hold_starts(&self, samples: &mut [(MediaTime, Vec<Option<f32>>)]) {
        let mut earliest = MediaTime::ZERO;
        for (time, _) in samples {
            if let Some(shown_from) = self.stepper.shown_from.get(time) {
                *time = (*shown_from).max(earliest);
            }
            earliest = MediaTime(time.ticks().saturating_add(1));
        }
    }

    fn values_of(
        &self,
        output: &DataOutputSpec,
        id: &DataSetId,
        mut gathered: Gathered,
    ) -> Result<DataValues, SessionError> {
        Ok(match output.kind {
            DataKind::Points | DataKind::Scalars | DataKind::Similarity => {
                gathered.samples.sort_by_key(|(time, _)| *time);
                if let Some(pair) = gathered
                    .samples
                    .windows(2)
                    .find(|pair| pair[0].0 == pair[1].0)
                {
                    return Err(SessionError::InvalidResult(format!(
                        "output {} has time {} twice (data set {id})",
                        output.name,
                        pair[0].0.ticks()
                    )));
                }
                let interpolation = output.interpolation.unwrap_or_default();
                if interpolation == DataInterpolation::Hold {
                    self.hold_starts(&mut gathered.samples);
                }
                let samples = DataSamples {
                    interpolation,
                    channels: output.channels.clone(),
                    times: gathered.samples.iter().map(|(time, _)| *time).collect(),
                    values: gathered
                        .samples
                        .into_iter()
                        .flat_map(|(_, values)| values)
                        .collect(),
                };
                match output.kind {
                    DataKind::Points => DataValues::Points(samples),
                    DataKind::Scalars => DataValues::Scalars(samples),
                    _ => DataValues::Similarity(samples),
                }
            }
            DataKind::Words => {
                gathered.words.sort_by_key(|word| (word.start, word.end));
                DataValues::Words(gathered.words)
            }
            DataKind::Intervals => {
                gathered
                    .intervals
                    .sort_by_key(|interval| (interval.start, interval.end));
                DataValues::Intervals(gathered.intervals)
            }
        })
    }
}

fn tap_of_a_node_the_project_has(
    project: &Project,
    read: &RequestInput,
) -> Result<Option<AudioTap>, RequestError> {
    let Some(tap) = read.audio_tap() else {
        return match read.tap {
            Some(_) => Err(RequestError::InvalidInput("tap needs node".to_owned())),
            None => Ok(None),
        };
    };
    let known = match &tap.node {
        AudioNodeRef::Track(id) => project.timeline.tracks.iter().any(|track| &track.id == id),
        AudioNodeRef::Bus(id) => project.audio.buses.iter().any(|bus| &bus.id == id),
    };
    if known {
        Ok(Some(tap))
    } else {
        Err(RequestError::InvalidInput(format!("unknown {}", tap.node)))
    }
}

/// The first sample starting at or after `time` at `rate`.
pub(crate) fn samples_ceil(time: MediaTime, rate: u32) -> i64 {
    let numerator = i128::from(time.ticks()) * i128::from(rate);
    let denominator = i128::from(TICKS_PER_SECOND);
    let samples =
        numerator.div_euclid(denominator) + i128::from(numerator.rem_euclid(denominator) != 0);
    i64::try_from(samples).unwrap_or(i64::MAX)
}

fn samples_nearest(time: MediaTime, rate: u32) -> i64 {
    let denominator = 2 * i128::from(TICKS_PER_SECOND);
    let numerator = 2 * i128::from(time.ticks()) * i128::from(rate) + i128::from(TICKS_PER_SECOND);
    i64::try_from(numerator.div_euclid(denominator)).unwrap_or(i64::MAX)
}

/// The first tick at or after sample `sample` at `rate`.
fn samples_to_ticks_ceil(sample: i64, rate: u32) -> i64 {
    let numerator = i128::from(sample) * i128::from(TICKS_PER_SECOND);
    let denominator = i128::from(rate.max(1));
    let ticks =
        numerator.div_euclid(denominator) + i128::from(numerator.rem_euclid(denominator) != 0);
    i64::try_from(ticks).unwrap_or(i64::MAX)
}

/// The frames of `rate` whose start lies in `range`: `[first, last)`.
fn timeline_frames(range: TimeRange, rate: FrameRate) -> Option<(i64, i64)> {
    let first_at_or_before = rate.frame_at_or_before(range.start())?;
    let first = if rate.frame_start(first_at_or_before)? < range.start() {
        first_at_or_before + 1
    } else {
        first_at_or_before
    };
    let last = rate.frame_at_or_before(MediaTime(range.end().ticks() - 1))? + 1;
    Some((first, last.max(first)))
}

fn next_grid_frame(
    rate: FrameRate,
    asked: MediaTime,
    shown: MediaTime,
    direction: Direction,
) -> Option<i64> {
    let asked = rate.frame_at_or_before(asked)?;
    Some(match direction {
        Direction::Forward => {
            let at_or_after = rate.frame_at_or_before(shown).map_or(asked + 1, |frame| {
                if rate.frame_start(frame) == Some(shown) {
                    frame
                } else {
                    frame + 1
                }
            });
            (asked + 1).max(at_or_after)
        }
        Direction::Backward => {
            let before = rate
                .frame_at_or_before(MediaTime(shown.ticks() - 1))
                .unwrap_or(i64::MIN);
            (asked - 1).min(before)
        }
    })
}

/// The frame a pass starting at `start` begins with, the one shown there, kept in `[first, last)`.
fn start_frame(start: MediaTime, rate: FrameRate, first: i64, last: i64) -> Option<i64> {
    let frame = rate.frame_at_or_before(start)?;
    (first < last).then(|| frame.clamp(first, last - 1))
}
