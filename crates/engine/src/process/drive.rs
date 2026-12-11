//! Rust processors, their emitters, and the loop that drives a [`ProcessSession`].

use std::collections::BTreeMap;
use std::fmt;

use alpha2_time::MediaTime;
use serde_json::{Value, json};

use crate::extract::{
    AudioInput, Delivery, Descriptor, ExtractorError, FramePlace, MaskFormat, Need, PassInfo,
    RunContext, SessionError, Step, Supplier, VideoFormat, VideoInput,
};

use super::session::{MediaSink, OutputSummary, ProcessEmit, ProcessEmitError, ProcessSession};

/// Collects what a processor emits for one call; the session validates it afterwards.
#[derive(Debug, Default)]
pub struct ProcessEmitter {
    emits: Vec<ProcessEmit>,
}

impl ProcessEmitter {
    /// Appends a planar `f32` audio block for `output`.
    pub fn audio_block(
        &mut self,
        output: &str,
        start_sample: i64,
        frames: u32,
        rate: u32,
        channels: u32,
        samples: Vec<f32>,
    ) {
        self.emits.push(ProcessEmit::AudioBlock {
            output: output.to_owned(),
            start_sample,
            frames,
            rate,
            channels,
            samples,
        });
    }

    /// Appends a full-range `luma8` matte frame for `output`.
    pub fn mask_frame(
        &mut self,
        output: &str,
        time: MediaTime,
        width: u32,
        height: u32,
        data: Vec<u8>,
    ) {
        self.emits.push(ProcessEmit::MaskFrame {
            output: output.to_owned(),
            time,
            width,
            height,
            format: MaskFormat::Luma8,
            data,
        });
    }

    /// Appends an already-built emit.
    pub fn push(&mut self, emit: ProcessEmit) {
        self.emits.push(emit);
    }

    /// Emits collected so far, in order.
    #[must_use]
    pub fn emits(&self) -> &[ProcessEmit] {
        &self.emits
    }

    /// Takes all collected emits, leaving the emitter empty.
    pub fn take(&mut self) -> Vec<ProcessEmit> {
        std::mem::take(&mut self.emits)
    }
}

/// A media processor driven ahead of time over a range to produce derived audio or matte files.
pub trait Processor {
    /// What the processor reads and emits.
    fn describe(&self) -> &Descriptor;

    /// The run begins; model loading belongs here.
    ///
    /// # Errors
    /// The processor's failure, which ends the run.
    fn begin(&mut self, context: &RunContext) -> Result<(), ExtractorError>;

    /// A pass begins.
    ///
    /// # Errors
    /// The processor's failure, which ends the run.
    fn pass(&mut self, pass: &PassInfo) -> Result<(), ExtractorError>;

    /// A video frame of the current pass.
    ///
    /// # Errors
    /// The processor's failure, which ends the run.
    fn video(&mut self, frame: &VideoInput, out: &mut ProcessEmitter)
    -> Result<(), ExtractorError>;

    /// Memory of exactly `len` bytes for the next supplied frame's delivered pixels, for a
    /// processor that would otherwise copy them.
    fn frame_buffer(&mut self, len: usize) -> Option<&mut [u8]> {
        let _ = len;
        None
    }

    /// An audio block of the current pass.
    ///
    /// # Errors
    /// The processor's failure, which ends the run.
    fn audio(&mut self, block: &AudioInput, out: &mut ProcessEmitter)
    -> Result<(), ExtractorError>;

    /// Every pass ended; trailing flush or whole-range work belongs here.
    ///
    /// # Errors
    /// The processor's failure, which ends the run.
    fn end(&mut self, out: &mut ProcessEmitter) -> Result<(), ExtractorError>;

    /// Discards reusable execution state when the session or sink rejects an emit or final result.
    fn discard(&mut self) {}
}

/// Why a processor run did not complete.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum ProcessDriveError {
    /// The processor failed.
    Processor(ExtractorError),
    /// The input supplier failed.
    Supplier(String),
    /// The session refused a supply, an emit, or the result.
    Session(SessionError),
    /// The media sink failed while writing a validated emit.
    Sink(String),
}

impl fmt::Display for ProcessDriveError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Processor(error) => write!(formatter, "processor failed: {error}"),
            Self::Supplier(error) => write!(formatter, "supplier failed: {error}"),
            Self::Session(error) => error.fmt(formatter),
            Self::Sink(error) => write!(formatter, "media sink failed: {error}"),
        }
    }
}

impl std::error::Error for ProcessDriveError {}

impl From<SessionError> for ProcessDriveError {
    fn from(error: SessionError) -> Self {
        Self::Session(error)
    }
}

impl From<ProcessEmitError> for ProcessDriveError {
    fn from(error: ProcessEmitError) -> Self {
        match error {
            ProcessEmitError::Session(error) => Self::Session(error),
            ProcessEmitError::Sink(message) => Self::Sink(message),
        }
    }
}

/// Answers a frame need of `session` from `supplier`, writing into memory `processor` offers when
/// it offers some.
///
/// # Errors
/// [`ProcessDriveError::Supplier`] for the supplier's failure, [`ProcessDriveError::Session`] for
/// a frame the session refuses.
pub fn supply_frame(
    session: &mut ProcessSession,
    need: &Need,
    processor: &mut dyn Processor,
    supplier: &mut dyn Supplier,
) -> Result<(), ProcessDriveError> {
    let rgba = matches!(
        need,
        Need::SourceFrame {
            format: VideoFormat::Rgba8,
            ..
        } | Need::TimelineFrame {
            format: VideoFormat::Rgba8,
            ..
        }
    );
    if !rgba {
        let Some(frame) = supplier.frame(need).map_err(ProcessDriveError::Supplier)? else {
            return Ok(session.supply_end()?);
        };
        let luma = usize::try_from(u64::from(frame.width) * u64::from(frame.height)).ok();
        return match luma.and_then(|len| processor.frame_buffer(len)) {
            Some(buffer) => Ok(session.supply_video_into(frame, buffer)?),
            None => Ok(session.supply_video(frame)?),
        };
    }
    let mut place = FramePlace::for_processor(processor);
    let frame = supplier
        .frame_into(need, &mut place)
        .map_err(ProcessDriveError::Supplier)?;
    match (frame, place.placed()) {
        (None, _) => Ok(session.supply_end()?),
        (Some(frame), None) => Ok(session.supply_video(frame)?),
        (Some(frame), Some(len)) => {
            let packed = u64::from(frame.width) * u64::from(frame.height) * 4;
            if u64::try_from(len).ok() != Some(packed) {
                return Err(ProcessDriveError::Supplier(format!(
                    "a frame of {}x{} placed in {len} bytes",
                    frame.width, frame.height
                )));
            }
            Ok(session.supply_placed_video(frame)?)
        }
    }
}

/// Runs `processor` through `session`, supplying inputs from `supplier` and forwarding validated
/// outputs into `sink`.
///
/// # Errors
/// [`ProcessDriveError`] for the first failure of the processor, supplier, session, or sink.
pub fn drive(
    mut session: ProcessSession,
    processor: &mut dyn Processor,
    supplier: &mut dyn Supplier,
    sink: &mut dyn MediaSink,
) -> Result<BTreeMap<String, OutputSummary>, ProcessDriveError> {
    let mut out = ProcessEmitter::default();
    processor
        .begin(&session.context())
        .map_err(ProcessDriveError::Processor)?;
    loop {
        match session.next() {
            Step::Need(need) => match &need {
                Need::SourceFrame { .. } | Need::TimelineFrame { .. } => {
                    supply_frame(&mut session, &need, processor, supplier)?;
                }
                Need::SourceAudio { .. } | Need::TimelineAudio { .. } => {
                    let block = supplier.audio(&need).map_err(ProcessDriveError::Supplier)?;
                    session.supply_audio(block)?;
                }
            },
            Step::Deliver(delivery) => {
                match &delivery {
                    Delivery::Video(frame) => processor.video(frame, &mut out),
                    Delivery::Audio(block) => processor.audio(block, &mut out),
                }
                .map_err(ProcessDriveError::Processor)?;
                if let Err(error) = session.emit(&out.take(), sink) {
                    processor.discard();
                    return Err(error.into());
                }
            }
            Step::PassBoundary { pass, direction } => {
                processor
                    .pass(&PassInfo { pass, direction })
                    .map_err(ProcessDriveError::Processor)?;
            }
            Step::Done => break,
        }
    }
    processor
        .end(&mut out)
        .map_err(ProcessDriveError::Processor)?;
    if let Err(error) = session.emit(&out.take(), sink) {
        processor.discard();
        return Err(error.into());
    }
    match session.finish() {
        Ok(summaries) => Ok(summaries),
        Err(error) => {
            processor.discard();
            Err(error.into())
        }
    }
}

/// A processor run's progress in the same JSON shape every surface reports.
#[must_use]
pub fn progress_json(session: &ProcessSession) -> Value {
    let (stage, pass) = session.stage();
    let progress = session.progress()[pass];
    json!({
        "stage": stage.name(),
        "pass": pass,
        "completed": progress.completed,
        "total": progress.total,
        "covered": progress.covered,
        "span": progress.span,
    })
}
