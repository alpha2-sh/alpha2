//! Processor contract for streaming derived audio and matte video ahead of time.

mod drive;
mod session;
#[cfg(test)]
mod tests;

pub use drive::{ProcessDriveError, ProcessEmitter, Processor, drive, progress_json, supply_frame};
pub use session::{
    MAX_MASK_PIXELS, MAX_WAV_RIFF_BYTES, MediaSink, OutputSummary, ProcessEmit, ProcessEmitError,
    ProcessEmitMeta, ProcessRequest, ProcessSession, range_start_sample,
};
