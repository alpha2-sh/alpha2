//! Host-driven step machine for processor plugins emitting derived media streams.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use alpha2_model::Project;
use alpha2_time::MediaTime;
use serde::{Deserialize, Serialize};

use crate::extract::{
    AudioChannels, Descriptor, InputStepper, MaskFormat, OutputSpec, PassProgress, PluginKind,
    RequestError, RequestInput, RunContext, SessionError, Stage, Step, SuppliedAudio,
    SuppliedFrame, validate_descriptor,
};

/// Maximum pixels per emitted matte frame (`2048 * 2048`).
pub const MAX_MASK_PIXELS: u64 = 2048 * 2048;

/// Maximum RIFF WAV payload and header size in bytes (32-bit RIFF chunk limit).
pub const MAX_WAV_RIFF_BYTES: u64 = u32::MAX as u64;

const WAV_EXTENSIBLE_HEADER_OVERHEAD: u64 = 60;

/// One run of a media processor.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessRequest {
    /// The descriptor's id.
    pub processor: String,
    /// The descriptor's version.
    pub version: u32,
    /// Parameters, validated against the descriptor's schema by the surface helper.
    #[serde(default)]
    pub params: serde_json::Map<String, serde_json::Value>,
    /// What is read.
    pub input: RequestInput,
    /// Declared media outputs to keep; outputs left out are validated and discarded.
    pub outputs: BTreeSet<String>,
}

/// One media chunk a processor emits.
#[derive(Clone, Debug, PartialEq)]
pub enum ProcessEmit {
    /// A planar block of an `audio` output.
    AudioBlock {
        /// The output's name.
        output: String,
        /// First sample's index at `rate` from the clock's zero.
        start_sample: i64,
        /// Frames in the block.
        frames: u32,
        /// Samples per second.
        rate: u32,
        /// Channels in the block.
        channels: u32,
        /// `frames * channels` planar samples, channel after channel.
        samples: Vec<f32>,
    },
    /// A full-range `luma8` frame of a `video_matte` output.
    MaskFrame {
        /// The output's name.
        output: String,
        /// Presentation time on the input's clock.
        time: MediaTime,
        /// Width in pixels.
        width: u32,
        /// Height in pixels.
        height: u32,
        /// Pixel format.
        format: MaskFormat,
        /// `width * height` tightly packed bytes, rows top first.
        data: Vec<u8>,
    },
}

impl ProcessEmit {
    /// The output name this emit targets.
    #[must_use]
    pub fn output(&self) -> &str {
        match self {
            Self::AudioBlock { output, .. } | Self::MaskFrame { output, .. } => output,
        }
    }
}

/// Receives validated media chunks as a processor emits them.
pub trait MediaSink {
    /// Writes one validated planar `f32` audio block for `output`.
    ///
    /// # Errors
    /// A sink or I/O failure, which ends the run.
    fn audio_block(
        &mut self,
        output: &str,
        start_sample: i64,
        frames: u32,
        rate: u32,
        channels: u32,
        samples: &[f32],
    ) -> Result<(), String>;

    /// Writes one validated full-range matte frame for `output`.
    ///
    /// # Errors
    /// A sink or I/O failure, which ends the run.
    fn mask_frame(
        &mut self,
        output: &str,
        time: MediaTime,
        width: u32,
        height: u32,
        format: MaskFormat,
        data: &[u8],
    ) -> Result<(), String>;
}

/// Why [`ProcessSession::emit`] failed.
#[derive(Clone, Debug, PartialEq)]
pub enum ProcessEmitError {
    /// An emitted record broke a session validation rule.
    Session(SessionError),
    /// The caller's [`MediaSink`] failed while writing a validated chunk.
    Sink(String),
}

impl fmt::Display for ProcessEmitError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Session(error) => error.fmt(formatter),
            Self::Sink(message) => write!(formatter, "media sink failed: {message}"),
        }
    }
}

impl std::error::Error for ProcessEmitError {}

impl From<SessionError> for ProcessEmitError {
    fn from(error: SessionError) -> Self {
        Self::Session(error)
    }
}

/// Summary of what a processor emitted for one requested output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputSummary {
    /// Derived audio output summary.
    Audio {
        /// Emitted sample rate, when at least one block was emitted.
        sample_rate: Option<u32>,
        /// Emitted channel count, when at least one block was emitted.
        channels: Option<u32>,
        /// Total frames emitted.
        frames: u64,
        /// First emitted block's `start_sample`, when at least one block was emitted.
        first_sample: Option<i64>,
    },
    /// Derived video matte output summary.
    VideoMatte {
        /// Emitted frame width, when at least one frame was emitted.
        width: Option<u32>,
        /// Emitted frame height, when at least one frame was emitted.
        height: Option<u32>,
        /// Total frames emitted.
        frames: u64,
        /// First emitted frame's presentation time, when at least one frame was emitted.
        first_time: Option<MediaTime>,
    },
}

#[derive(Clone, Debug, Default)]
struct AudioOutputState {
    rate: Option<u32>,
    channels: Option<u32>,
    first_sample: Option<i64>,
    next_sample: Option<i64>,
    frames: u64,
}

#[derive(Clone, Debug, Default)]
struct MatteOutputState {
    size: Option<(u32, u32)>,
    first_time: Option<MediaTime>,
    last_time: Option<MediaTime>,
    frames: u64,
}

#[derive(Clone, Debug)]
enum OutputState {
    Audio(AudioOutputState),
    VideoMatte(MatteOutputState),
}

/// One run of a media processor over a range, driven by the host.
///
/// Mirrors [`crate::extract::ExtractSession`], validating emitted [`ProcessEmit`] records against
/// the descriptor's media outputs and forwarding requested outputs directly to a [`MediaSink`].
#[derive(Debug)]
pub struct ProcessSession {
    descriptor: Descriptor,
    request: ProcessRequest,
    stepper: InputStepper,
    states: BTreeMap<String, OutputState>,
}

impl ProcessSession {
    /// Starts a run of the processor `descriptor` describes, as `request` asks, over `project`.
    ///
    /// # Errors
    /// [`RequestError`] when the descriptor or request breaks a rule.
    pub fn new(
        project: &Project,
        descriptor: &Descriptor,
        request: ProcessRequest,
    ) -> Result<Self, RequestError> {
        validate_descriptor(descriptor, PluginKind::Processor)?;
        if request.processor != descriptor.id || request.version != descriptor.version {
            return Err(RequestError::WrongExtractor);
        }
        let (stepper, _) = InputStepper::new(project, descriptor, &request.input)?;
        for name in &request.outputs {
            if !descriptor
                .outputs
                .iter()
                .any(|output| output.name() == name)
            {
                return Err(RequestError::InvalidOutputs(format!(
                    "undeclared output {name}"
                )));
            }
        }
        let states = descriptor
            .outputs
            .iter()
            .filter_map(|output| match output {
                OutputSpec::Audio { name, .. } => Some((
                    name.clone(),
                    OutputState::Audio(AudioOutputState::default()),
                )),
                OutputSpec::VideoMatte { name, .. } => Some((
                    name.clone(),
                    OutputState::VideoMatte(MatteOutputState::default()),
                )),
                OutputSpec::Data(_) => None,
            })
            .collect();
        Ok(Self {
            descriptor: descriptor.clone(),
            request,
            stepper,
            states,
        })
    }

    /// The run's context, for the processor's `begin`.
    #[must_use]
    pub fn context(&self) -> RunContext {
        self.stepper.context()
    }

    /// The descriptor the session runs.
    #[must_use]
    pub const fn descriptor(&self) -> &Descriptor {
        &self.descriptor
    }

    /// The request the session runs.
    #[must_use]
    pub const fn request(&self) -> &ProcessRequest {
        &self.request
    }

    /// Each pass's deliveries and how much of its span it has read.
    #[must_use]
    pub fn progress(&self) -> &[PassProgress] {
        self.stepper.progress()
    }

    /// The stage the run is in and the pass that concerns.
    #[must_use]
    pub fn stage(&self) -> (Stage, usize) {
        self.stepper.stage()
    }

    /// The next step. Calling it again before supplying an outstanding need repeats the need.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Step {
        self.stepper.next()
    }

    /// Answers an outstanding frame need.
    ///
    /// # Errors
    /// [`SessionError::UnexpectedSupply`] when no frame is asked for, or the frame breaks the need.
    pub fn supply_video(&mut self, frame: SuppliedFrame) -> Result<(), SessionError> {
        self.stepper.supply_video(frame)
    }

    /// Answers an outstanding RGBA frame need with pixels already written into the processor's
    /// frame buffer.
    ///
    /// # Errors
    /// As [`Self::supply_video`], and when the need is not for RGBA frames.
    pub fn supply_placed_video(&mut self, frame: SuppliedFrame) -> Result<(), SessionError> {
        self.stepper.supply_placed_video(frame)
    }

    /// Answers an outstanding frame need, writing the delivered pixels into `buffer`.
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
    /// [`SessionError::UnexpectedSupply`] when no audio is asked for, or the block breaks the need.
    pub fn supply_audio(&mut self, block: SuppliedAudio) -> Result<(), SessionError> {
        self.stepper.supply_audio(block)
    }

    /// Validates all emits in `emits`, then forwards requested outputs to `sink`.
    ///
    /// If any emit fails validation, nothing in the batch is recorded or forwarded to `sink`.
    ///
    /// # Errors
    /// [`ProcessEmitError::Session`] for the first invalid emit, or [`ProcessEmitError::Sink`] if
    /// `sink` fails while consuming a validated emit.
    pub fn emit(
        &mut self,
        emits: &[ProcessEmit],
        sink: &mut dyn MediaSink,
    ) -> Result<(), ProcessEmitError> {
        if emits.is_empty() {
            return Ok(());
        }
        let mut next_states = self.states.clone();
        for (index, emit) in emits.iter().enumerate() {
            self.check_emit(emit, &mut next_states).map_err(|reason| {
                ProcessEmitError::Session(SessionError::InvalidEmit { index, reason })
            })?;
        }
        self.states = next_states;
        for emit in emits {
            if !self.request.outputs.contains(emit.output()) {
                continue;
            }
            match emit {
                ProcessEmit::AudioBlock {
                    output,
                    start_sample,
                    frames,
                    rate,
                    channels,
                    samples,
                } => {
                    if *frames == 0 {
                        continue;
                    }
                    sink.audio_block(output, *start_sample, *frames, *rate, *channels, samples)
                        .map_err(ProcessEmitError::Sink)?;
                }
                ProcessEmit::MaskFrame {
                    output,
                    time,
                    width,
                    height,
                    format,
                    data,
                } => {
                    sink.mask_frame(output, *time, *width, *height, *format, data)
                        .map_err(ProcessEmitError::Sink)?;
                }
            }
        }
        Ok(())
    }

    fn output_spec(&self, name: &str) -> Option<&OutputSpec> {
        self.descriptor
            .outputs
            .iter()
            .find(|output| output.name() == name)
    }

    #[allow(clippy::too_many_lines)]
    fn check_emit(
        &self,
        emit: &ProcessEmit,
        states: &mut BTreeMap<String, OutputState>,
    ) -> Result<(), String> {
        let in_pass = self.stepper.in_pass().map_err(str::to_owned)?;
        if in_pass.is_some() && self.stepper.delivered().is_none() {
            return Err("nothing has been delivered in this pass".to_owned());
        }
        let name = emit.output();
        let spec = self
            .output_spec(name)
            .ok_or_else(|| format!("undeclared output {name}"))?;
        let state = states
            .get_mut(name)
            .ok_or_else(|| format!("undeclared output {name}"))?;
        match (spec, state, emit) {
            (
                OutputSpec::Audio {
                    sample_rate,
                    channels: spec_channels,
                    ..
                },
                OutputState::Audio(state),
                ProcessEmit::AudioBlock {
                    start_sample,
                    frames,
                    rate,
                    channels,
                    samples,
                    ..
                },
            ) => {
                if !alpha2_model::SAMPLE_RATE_RANGE.contains(rate) {
                    return Err(format!("output {name}: sample rate {rate} is out of range"));
                }
                if sample_rate.is_some_and(|fixed| fixed != *rate) {
                    return Err(format!(
                        "output {name}: sample rate {rate} does not match descriptor"
                    ));
                }
                if state.rate.is_some_and(|previous| previous != *rate) {
                    return Err(format!("output {name}: sample rate changed mid-stream"));
                }
                let max_channels =
                    u32::try_from(alpha2_media::MAX_AUDIO_CHANNELS).unwrap_or(u32::MAX);
                if *channels == 0 || *channels > max_channels {
                    return Err(format!(
                        "output {name}: channel count {channels} is invalid"
                    ));
                }
                if *spec_channels == AudioChannels::Mono && *channels != 1 {
                    return Err(format!(
                        "output {name}: descriptor declares mono, got {channels} channels"
                    ));
                }
                if *spec_channels == AudioChannels::Source
                    && self
                        .stepper
                        .delivered_audio_channels()
                        .is_some_and(|input_channels| input_channels != *channels)
                {
                    return Err(format!(
                        "output {name}: channel count {channels} does not match source audio"
                    ));
                }
                if state.channels.is_some_and(|previous| previous != *channels) {
                    return Err(format!("output {name}: channel count changed mid-stream"));
                }
                let expected = u64::from(*frames)
                    .checked_mul(u64::from(*channels))
                    .and_then(|count| usize::try_from(count).ok());
                if expected != Some(samples.len()) {
                    return Err(format!(
                        "output {name}: sample count {} does not equal frames * channels",
                        samples.len()
                    ));
                }
                if samples.iter().any(|sample| !sample.is_finite()) {
                    return Err(format!(
                        "output {name}: audio block holds non-finite sample"
                    ));
                }
                if *start_sample < 0 {
                    return Err(format!(
                        "output {name}: start_sample {start_sample} is negative"
                    ));
                }
                if state
                    .next_sample
                    .is_some_and(|previous_end| *start_sample < previous_end)
                {
                    return Err(format!(
                        "output {name}: start_sample {start_sample} overlaps or precedes previous block"
                    ));
                }
                let end_sample = start_sample
                    .checked_add(i64::from(*frames))
                    .ok_or_else(|| format!("output {name}: sample index overflow"))?;
                let first_sample = state.first_sample.unwrap_or(*start_sample);
                let span_frames = u64::try_from(end_sample - first_sample)
                    .map_err(|_| format!("output {name}: invalid sample span"))?;
                let data_bytes = span_frames
                    .checked_mul(u64::from(*channels))
                    .and_then(|total| total.checked_mul(4))
                    .and_then(|bytes| bytes.checked_add(WAV_EXTENSIBLE_HEADER_OVERHEAD));
                if data_bytes.is_none_or(|total| total > MAX_WAV_RIFF_BYTES) {
                    return Err(format!(
                        "output {name}: audio exceeds the 4 GiB RIFF WAV limit"
                    ));
                }
                state.rate = Some(*rate);
                state.channels = Some(*channels);
                if state.first_sample.is_none() {
                    state.first_sample = Some(*start_sample);
                }
                state.next_sample = Some(end_sample);
                state.frames = state.frames.saturating_add(u64::from(*frames));
                Ok(())
            }
            (
                OutputSpec::VideoMatte { max_size, .. },
                OutputState::VideoMatte(state),
                ProcessEmit::MaskFrame {
                    time,
                    width,
                    height,
                    format,
                    data,
                    ..
                },
            ) => {
                let MaskFormat::Luma8 = format;
                if *width == 0 || *height == 0 {
                    return Err(format!("output {name}: mask frame has zero dimension"));
                }
                if max_size.is_some_and(|limit| width.max(height) > &limit) {
                    return Err(format!(
                        "output {name}: mask frame {width}x{height} exceeds max_size"
                    ));
                }
                let pixels = u64::from(*width) * u64::from(*height);
                if pixels > MAX_MASK_PIXELS || !alpha2_media::frame_size_supported(*width, *height)
                {
                    return Err(format!(
                        "output {name}: mask frame {width}x{height} exceeds pixel limit"
                    ));
                }
                if u64::try_from(data.len()).ok() != Some(pixels) {
                    return Err(format!(
                        "output {name}: mask frame byte count {} does not equal width * height",
                        data.len()
                    ));
                }
                if state
                    .size
                    .is_some_and(|previous| previous != (*width, *height))
                {
                    return Err(format!("output {name}: mask frame dimensions changed"));
                }
                if time.ticks() < 0 {
                    return Err(format!("output {name}: mask frame time is negative"));
                }
                if self.stepper.is_video() {
                    if !self.stepper.delivered_pts().contains(time) {
                        return Err(format!(
                            "output {name}: mask frame time {} does not match a delivered frame",
                            time.ticks()
                        ));
                    }
                } else if !self.stepper.range().contains(*time) {
                    return Err(format!(
                        "output {name}: mask frame time {} lies outside the range",
                        time.ticks()
                    ));
                }
                if state.last_time.is_some_and(|previous| *time <= previous) {
                    return Err(format!(
                        "output {name}: mask frame times are not strictly increasing"
                    ));
                }
                state.size = Some((*width, *height));
                if state.first_time.is_none() {
                    state.first_time = Some(*time);
                }
                state.last_time = Some(*time);
                state.frames = state.frames.saturating_add(1);
                Ok(())
            }
            (OutputSpec::Audio { .. }, _, ProcessEmit::MaskFrame { .. }) => Err(format!(
                "output {name}: audio output takes audio blocks, not mask frames"
            )),
            (OutputSpec::VideoMatte { .. }, _, ProcessEmit::AudioBlock { .. }) => Err(format!(
                "output {name}: video_matte output takes mask frames, not audio blocks"
            )),
            _ => Err(format!("output {name}: incompatible emit")),
        }
    }

    /// Finalizes the session after [`Step::Done`] and returns per-output summaries for every
    /// requested output.
    ///
    /// # Errors
    /// [`SessionError::InvalidResult`] when called before [`Step::Done`].
    pub fn finish(&mut self) -> Result<BTreeMap<String, OutputSummary>, SessionError> {
        if !self.stepper.is_done() {
            return Err(SessionError::InvalidResult(
                "the run is not done".to_owned(),
            ));
        }
        self.stepper.mark_finished();
        let mut summaries = BTreeMap::new();
        for name in &self.request.outputs {
            let state = self
                .states
                .get(name)
                .ok_or_else(|| SessionError::InvalidResult(format!("undeclared output {name}")))?;
            let summary = match state {
                OutputState::Audio(audio) => OutputSummary::Audio {
                    sample_rate: audio.rate,
                    channels: audio.channels,
                    frames: audio.frames,
                    first_sample: audio.first_sample,
                },
                OutputState::VideoMatte(matte) => OutputSummary::VideoMatte {
                    width: matte.size.map(|(w, _)| w),
                    height: matte.size.map(|(_, h)| h),
                    frames: matte.frames,
                    first_time: matte.first_time,
                },
            };
            summaries.insert(name.clone(), summary);
        }
        Ok(summaries)
    }
}
