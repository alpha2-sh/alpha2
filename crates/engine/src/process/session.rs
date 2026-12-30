//! Host-driven step machine for processor plugins emitting derived media streams.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use alpha2_media::SpeakerLayout;
use alpha2_model::Project;
use alpha2_time::{MediaTime, TICKS_PER_SECOND};
use serde::{Deserialize, Serialize};

use crate::extract::{
    AudioChannels, Descriptor, Direction, InputStepper, MaskFormat, OutputSpec, PassProgress,
    PluginKind, RequestError, RequestInput, RunContext, SessionError, Stage, Step, SuppliedAudio,
    SuppliedFrame, params_problem, samples_ceil, validate_descriptor,
};

/// Maximum pixels per emitted matte frame (`2048 * 2048`).
pub const MAX_MASK_PIXELS: u64 = 2048 * 2048;

/// Maximum RIFF WAV payload and header size in bytes (32-bit RIFF chunk limit).
pub const MAX_WAV_RIFF_BYTES: u64 = u32::MAX as u64;

const WAV_EXTENSIBLE_HEADER_OVERHEAD: u64 = 60;

/// The sample index at `rate` corresponding to the start of a request range.
///
/// Derived WAV files begin at this sample index, padding any leading gap before the first emitted
/// block with silence.
#[must_use]
pub fn range_start_sample(range_start: MediaTime, rate: u32) -> i64 {
    samples_ceil(range_start, rate)
}

/// One run of a media processor.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProcessRequest {
    /// The descriptor's id.
    pub processor: String,
    /// The descriptor's version.
    pub version: u32,
    /// Parameters, which the descriptor's `params_schema` takes.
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

    /// Metadata of this emit for [`ProcessSession::check_emit`].
    #[must_use]
    pub fn meta(&self) -> ProcessEmitMeta<'_> {
        match self {
            Self::AudioBlock {
                output,
                start_sample,
                frames,
                rate,
                channels,
                samples,
            } => ProcessEmitMeta::AudioBlock {
                output,
                start_sample: *start_sample,
                frames: *frames,
                rate: *rate,
                channels: *channels,
                sample_count: samples.len(),
                all_finite: samples.iter().all(|sample| sample.is_finite()),
            },
            Self::MaskFrame {
                output,
                time,
                width,
                height,
                format,
                data,
            } => ProcessEmitMeta::MaskFrame {
                output,
                time: *time,
                width: *width,
                height: *height,
                format: *format,
                byte_len: data.len(),
            },
        }
    }
}

/// Metadata of one media chunk a processor emits, without its sample or pixel payload.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProcessEmitMeta<'a> {
    /// Metadata of an `audio` output block.
    AudioBlock {
        /// The output's name.
        output: &'a str,
        /// First sample's index at `rate` from the clock's zero.
        start_sample: i64,
        /// Frames in the block.
        frames: u32,
        /// Samples per second.
        rate: u32,
        /// Channels in the block.
        channels: u32,
        /// Sample count in the block (`frames * channels`).
        sample_count: usize,
        /// Whether every sample in the block is finite.
        all_finite: bool,
    },
    /// Metadata of a `video_matte` output frame.
    MaskFrame {
        /// The output's name.
        output: &'a str,
        /// Presentation time on the input's clock.
        time: MediaTime,
        /// Width in pixels (must be even and non-zero).
        width: u32,
        /// Height in pixels (must be even and non-zero).
        height: u32,
        /// Pixel format.
        format: MaskFormat,
        /// Payload byte count (`width * height`).
        byte_len: usize,
    },
}

impl<'a> ProcessEmitMeta<'a> {
    /// The output name this emit targets.
    #[must_use]
    pub const fn output(&self) -> &'a str {
        match self {
            Self::AudioBlock { output, .. } | Self::MaskFrame { output, .. } => output,
        }
    }
}

/// Receives validated media chunks as a processor emits them.
pub trait MediaSink {
    /// Writes one validated planar `f32` audio block for `output`, whose channels feed `speakers`:
    /// the input's for an output with the source's channels.
    ///
    /// # Errors
    /// A sink or I/O failure, which ends the run.
    fn audio_block(
        &mut self,
        output: &str,
        start_sample: i64,
        frames: u32,
        rate: u32,
        speakers: &SpeakerLayout,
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
///
/// Both output kinds are positioned from the request range start: derived WAV audio begins at
/// `range_start_sample` (padding any leading gap with silence), and derived video mattes use
/// timestamps relative to the request range start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputSummary {
    /// Derived audio output summary, positioned from `range_start_sample`.
    Audio {
        /// Emitted sample rate.
        sample_rate: u32,
        /// Emitted channel count.
        channels: u32,
        /// Total frames emitted.
        frames: u64,
        /// Request range start in samples at `sample_rate` (the WAV origin).
        range_start_sample: i64,
    },
    /// Derived video matte output summary, positioned from the request range start.
    VideoMatte {
        /// Emitted frame width (even, non-zero).
        width: u32,
        /// Emitted frame height (even, non-zero).
        height: u32,
        /// Total frames emitted.
        frames: u64,
    },
}

#[derive(Clone, Debug, Default)]
struct AudioOutputState {
    rate: Option<u32>,
    channels: Option<u32>,
    next_sample: Option<i64>,
    frames: u64,
}

#[derive(Clone, Debug, Default)]
struct MatteOutputState {
    size: Option<(u32, u32)>,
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
        if let Some(why) = params_problem(&descriptor.params_schema, &request.params) {
            return Err(RequestError::InvalidParams(why));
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
        self.stepper.context(&self.request.params)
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
    #[expect(
        clippy::should_implement_trait,
        reason = "step machine matches ExtractSession::next"
    )]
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
    /// [`SessionError::UnexpectedSupply`] when no audio is asked for, or the block breaks the need;
    /// [`SessionError::OutputTooLarge`] for the first block when a requested audio output of the
    /// whole range would not fit in a WAV file.
    pub fn supply_audio(&mut self, block: SuppliedAudio) -> Result<(), SessionError> {
        if self.stepper.delivered_speakers().is_none()
            && let Some(delivered_rate) = self.stepper.wanted_audio_rate()
        {
            for spec in &self.descriptor.outputs {
                if let OutputSpec::Audio {
                    name,
                    sample_rate,
                    channels,
                    ..
                } = spec
                    && self.request.outputs.contains(name)
                {
                    let rate = sample_rate.unwrap_or(delivered_rate);
                    let channels = match channels {
                        AudioChannels::Mono => 1,
                        AudioChannels::Source => block.channels(),
                    };
                    let (start, end) = self.stepper.sample_span(rate);
                    wav_holds(name, end - start, rate, channels)?;
                }
            }
        }
        self.stepper.supply_audio(block)
    }

    /// The speakers a block of `channels` channels of `output` feeds: those of the first audio
    /// delivered for an output with the source's channels, else the default for the count.
    #[must_use]
    pub fn output_speakers(&self, output: &str, channels: u32) -> SpeakerLayout {
        let count = usize::try_from(channels).unwrap_or(0);
        let takes_source = matches!(
            self.descriptor
                .outputs
                .iter()
                .find(|spec| spec.name() == output),
            Some(OutputSpec::Audio {
                channels: AudioChannels::Source,
                ..
            })
        );
        self.stepper
            .delivered_speakers()
            .filter(|speakers| takes_source && speakers.channels() == count)
            .copied()
            .or_else(|| SpeakerLayout::default_for(count))
            .unwrap_or(SpeakerLayout::MONO)
    }

    /// The request range start in samples at `rate` (the WAV origin for an audio output at `rate`).
    #[must_use]
    pub fn range_start_sample(&self, rate: u32) -> i64 {
        range_start_sample(self.stepper.range().start(), rate)
    }

    /// Validates one emitted chunk's metadata and updates session output state without reading
    /// its payload.
    ///
    /// Returns `true` when the output is requested by the run and should be written to a sink, or
    /// `false` when it is a declared output that should be discarded after validation.
    ///
    /// # Errors
    /// [`SessionError::InvalidEmit`] when the chunk breaks a validation rule, and
    /// [`SessionError::OutputTooLarge`] when it ends past what a WAV file holds; session state is
    /// unchanged on error.
    pub fn check_emit(&mut self, meta: ProcessEmitMeta<'_>) -> Result<bool, SessionError> {
        let mut next_states = self.states.clone();
        validate_emit(&self.descriptor, &self.stepper, meta, &mut next_states)
            .map_err(|reason| SessionError::InvalidEmit { index: 0, reason })?;
        block_fits_a_wav(&self.stepper, meta)?;
        self.states = next_states;
        Ok(self.request.outputs.contains(meta.output()))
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
            validate_emit(
                &self.descriptor,
                &self.stepper,
                emit.meta(),
                &mut next_states,
            )
            .map_err(|reason| {
                ProcessEmitError::Session(SessionError::InvalidEmit { index, reason })
            })?;
            block_fits_a_wav(&self.stepper, emit.meta())?;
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
                    let speakers = self.output_speakers(output, *channels);
                    sink.audio_block(output, *start_sample, *frames, *rate, &speakers, samples)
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

    /// Finalizes the session after [`Step::Done`] and returns per-output summaries for every
    /// requested output.
    ///
    /// # Errors
    /// [`SessionError::InvalidResult`] when called before [`Step::Done`], or
    /// [`SessionError::EmptyOutput`] when a requested output received no frames or audio samples.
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
                OutputState::Audio(audio) => {
                    let (Some(sample_rate), Some(channels)) = (audio.rate, audio.channels) else {
                        return Err(SessionError::EmptyOutput(name.clone()));
                    };
                    if audio.frames == 0 {
                        return Err(SessionError::EmptyOutput(name.clone()));
                    }
                    let (range_start_sample, _) = self.stepper.sample_span(sample_rate);
                    OutputSummary::Audio {
                        sample_rate,
                        channels,
                        frames: audio.frames,
                        range_start_sample,
                    }
                }
                OutputState::VideoMatte(matte) => {
                    let Some((width, height)) = matte.size else {
                        return Err(SessionError::EmptyOutput(name.clone()));
                    };
                    if matte.frames == 0 {
                        return Err(SessionError::EmptyOutput(name.clone()));
                    }
                    OutputSummary::VideoMatte {
                        width,
                        height,
                        frames: matte.frames,
                    }
                }
            };
            summaries.insert(name.clone(), summary);
        }
        Ok(summaries)
    }
}

fn validate_emit(
    descriptor: &Descriptor,
    stepper: &InputStepper,
    meta: ProcessEmitMeta<'_>,
    states: &mut BTreeMap<String, OutputState>,
) -> Result<(), String> {
    let in_pass = stepper.in_pass().map_err(str::to_owned)?;
    if in_pass.is_some() && stepper.delivered().is_none() {
        return Err("nothing has been delivered in this pass".to_owned());
    }
    let name = meta.output();
    let spec = descriptor
        .outputs
        .iter()
        .find(|output| output.name() == name)
        .ok_or_else(|| format!("undeclared output {name}"))?;
    let state = states
        .get_mut(name)
        .ok_or_else(|| format!("undeclared output {name}"))?;
    match (spec, state, meta) {
        (
            OutputSpec::Audio {
                sample_rate,
                channels: spec_channels,
                ..
            },
            OutputState::Audio(state),
            ProcessEmitMeta::AudioBlock {
                start_sample,
                frames,
                rate,
                channels,
                sample_count,
                all_finite,
                ..
            },
        ) => validate_audio_emit(
            stepper,
            in_pass,
            name,
            (*sample_rate, *spec_channels),
            state,
            AudioBlockCheck {
                start_sample,
                frames,
                rate,
                channels,
                sample_count,
                all_finite,
            },
        ),
        (
            OutputSpec::VideoMatte { max_size, .. },
            OutputState::VideoMatte(state),
            ProcessEmitMeta::MaskFrame {
                time,
                width,
                height,
                format,
                byte_len,
                ..
            },
        ) => validate_mask_emit(
            stepper,
            name,
            *max_size,
            state,
            (time, width, height, format, byte_len),
        ),
        (OutputSpec::Audio { .. }, _, ProcessEmitMeta::MaskFrame { .. }) => Err(format!(
            "output {name}: audio output takes audio blocks, not mask frames"
        )),
        (OutputSpec::VideoMatte { .. }, _, ProcessEmitMeta::AudioBlock { .. }) => Err(format!(
            "output {name}: video_matte output takes mask frames, not audio blocks"
        )),
        _ => Err(format!("output {name}: incompatible emit")),
    }
}

#[derive(Clone, Copy)]
struct AudioBlockCheck {
    start_sample: i64,
    frames: u32,
    rate: u32,
    channels: u32,
    sample_count: usize,
    all_finite: bool,
}

fn validate_audio_emit(
    stepper: &InputStepper,
    in_pass: Option<usize>,
    name: &str,
    (spec_rate, spec_channels): (Option<u32>, AudioChannels),
    state: &mut AudioOutputState,
    block: AudioBlockCheck,
) -> Result<(), String> {
    let AudioBlockCheck {
        start_sample,
        frames,
        rate,
        channels,
        sample_count,
        all_finite,
    } = block;
    if !alpha2_model::SAMPLE_RATE_RANGE.contains(&rate) {
        return Err(format!("output {name}: sample rate {rate} is out of range"));
    }
    if spec_rate.is_some_and(|fixed| fixed != rate) {
        return Err(format!(
            "output {name}: sample rate {rate} does not match descriptor"
        ));
    }
    if state.rate.is_some_and(|previous| previous != rate) {
        return Err(format!("output {name}: sample rate changed mid-stream"));
    }
    let max_channels = u32::try_from(alpha2_media::MAX_AUDIO_CHANNELS).unwrap_or(u32::MAX);
    if channels == 0 || channels > max_channels {
        return Err(format!(
            "output {name}: channel count {channels} is invalid"
        ));
    }
    if spec_channels == AudioChannels::Mono && channels != 1 {
        return Err(format!(
            "output {name}: descriptor declares mono, got {channels} channels"
        ));
    }
    if spec_channels == AudioChannels::Source
        && stepper
            .delivered_speakers()
            .is_some_and(|speakers| u32::try_from(speakers.channels()) != Ok(channels))
    {
        return Err(format!(
            "output {name}: channel count {channels} does not match source audio"
        ));
    }
    if state.channels.is_some_and(|previous| previous != channels) {
        return Err(format!("output {name}: channel count changed mid-stream"));
    }
    let expected = u64::from(frames)
        .checked_mul(u64::from(channels))
        .and_then(|count| usize::try_from(count).ok());
    if expected != Some(sample_count) {
        return Err(format!(
            "output {name}: sample count {sample_count} does not equal frames * channels"
        ));
    }
    if !all_finite {
        return Err(format!(
            "output {name}: audio block holds non-finite sample"
        ));
    }
    if start_sample < 0 {
        return Err(format!(
            "output {name}: start_sample {start_sample} is negative"
        ));
    }
    if state
        .next_sample
        .is_some_and(|previous_end| start_sample < previous_end)
    {
        return Err(format!(
            "output {name}: start_sample {start_sample} overlaps or precedes previous block"
        ));
    }
    let end_sample = start_sample
        .checked_add(i64::from(frames))
        .ok_or_else(|| format!("output {name}: sample index overflow"))?;
    let (range_start_sample, range_end_sample) = stepper.sample_span(rate);
    if start_sample < range_start_sample || end_sample > range_end_sample {
        return Err(format!(
            "output {name}: audio block {start_sample}..{end_sample} lies outside the request range {range_start_sample}..{range_end_sample}"
        ));
    }
    if let Some(pass) = in_pass
        && !audio_block_reached(stepper, pass, start_sample, end_sample, rate)
    {
        return Err(format!(
            "output {name}: audio block {start_sample}..{end_sample} is beyond what this pass has delivered"
        ));
    }
    state.rate = Some(rate);
    state.channels = Some(channels);
    state.next_sample = Some(end_sample);
    state.frames = state.frames.saturating_add(u64::from(frames));
    Ok(())
}

fn wav_holds(output: &str, frames: i64, rate: u32, channels: u32) -> Result<(), SessionError> {
    let frame_bytes = u64::from(channels.max(1)) * 4;
    let bytes = u64::try_from(frames)
        .unwrap_or(0)
        .saturating_mul(frame_bytes)
        .saturating_add(WAV_EXTENSIBLE_HEADER_OVERHEAD);
    if bytes <= MAX_WAV_RIFF_BYTES {
        return Ok(());
    }
    let most = (MAX_WAV_RIFF_BYTES - WAV_EXTENSIBLE_HEADER_OVERHEAD) / frame_bytes;
    Err(SessionError::OutputTooLarge {
        output: output.to_owned(),
        bytes,
        longest_ticks: alpha2_media::sample_ticks_floor(
            i64::try_from(most).unwrap_or(i64::MAX),
            rate,
        ),
    })
}

fn block_fits_a_wav(stepper: &InputStepper, meta: ProcessEmitMeta<'_>) -> Result<(), SessionError> {
    let ProcessEmitMeta::AudioBlock {
        output,
        start_sample,
        frames,
        rate,
        channels,
        ..
    } = meta
    else {
        return Ok(());
    };
    let (range_start, _) = stepper.sample_span(rate);
    let end = start_sample.saturating_add(i64::from(frames));
    wav_holds(output, end.saturating_sub(range_start), rate, channels)
}

fn audio_block_reached(
    stepper: &InputStepper,
    pass: usize,
    start_sample: i64,
    end_sample: i64,
    rate: u32,
) -> bool {
    let direction = stepper.pass_direction(pass);
    if let Some((deliv_start, deliv_end, deliv_rate)) = stepper.delivered_audio() {
        return match direction {
            Direction::Forward => {
                i128::from(end_sample) * i128::from(deliv_rate)
                    <= i128::from(deliv_end) * i128::from(rate)
            }
            Direction::Backward => {
                i128::from(start_sample) * i128::from(deliv_rate)
                    >= i128::from(deliv_start) * i128::from(rate)
            }
        };
    }
    let Some(bound) = stepper.delivered() else {
        return false;
    };
    match direction {
        Direction::Forward => {
            i128::from(end_sample) * i128::from(TICKS_PER_SECOND)
                <= i128::from(bound.ticks()) * i128::from(rate)
        }
        Direction::Backward => {
            i128::from(start_sample) * i128::from(TICKS_PER_SECOND)
                >= i128::from(bound.ticks()) * i128::from(rate)
        }
    }
}

fn validate_mask_emit(
    stepper: &InputStepper,
    name: &str,
    max_size: Option<u32>,
    state: &mut MatteOutputState,
    (time, width, height, format, byte_len): (MediaTime, u32, u32, MaskFormat, usize),
) -> Result<(), String> {
    let MaskFormat::Luma8 = format;
    if width == 0 || height == 0 {
        return Err(format!("output {name}: mask frame has zero dimension"));
    }
    if !width.is_multiple_of(2) || !height.is_multiple_of(2) {
        return Err(format!(
            "output {name}: mask frame {width}x{height} must have even width and height"
        ));
    }
    if max_size.is_some_and(|limit| width.max(height) > limit) {
        return Err(format!(
            "output {name}: mask frame {width}x{height} exceeds max_size"
        ));
    }
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_MASK_PIXELS || !alpha2_media::frame_size_supported(width, height) {
        return Err(format!(
            "output {name}: mask frame {width}x{height} exceeds pixel limit"
        ));
    }
    if u64::try_from(byte_len).ok() != Some(pixels) {
        return Err(format!(
            "output {name}: mask frame byte count {byte_len} does not equal width * height"
        ));
    }
    if state
        .size
        .is_some_and(|previous| previous != (width, height))
    {
        return Err(format!("output {name}: mask frame dimensions changed"));
    }
    if time.ticks() < 0 {
        return Err(format!("output {name}: mask frame time is negative"));
    }
    if stepper.is_video() {
        if !stepper.delivered_frame(time) {
            return Err(format!(
                "output {name}: mask frame time {} does not match a delivered frame",
                time.ticks()
            ));
        }
    } else if !stepper.range().contains(time) {
        return Err(format!(
            "output {name}: mask frame time {} lies outside the range",
            time.ticks()
        ));
    }
    if state.last_time.is_some_and(|previous| time <= previous) {
        return Err(format!(
            "output {name}: mask frame times are not strictly increasing"
        ));
    }
    state.size = Some((width, height));
    state.last_time = Some(time);
    state.frames = state.frames.saturating_add(1);
    Ok(())
}
