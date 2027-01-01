//! Deterministic timeline primitives.

mod audio_grid;
mod error;
mod frame_rate;
mod media_time;
mod picture_grid;
mod range;

pub use audio_grid::{AUDIO_STRETCH, AudioFrameGrid, AudioTimes, RoundedTimes};
pub use error::{FrameRateError, TimeRangeError};
pub use frame_rate::FrameRate;
pub use media_time::{
    MAX_SERIALIZED_TICKS, MediaTime, PRESENTATION_SLACK, ROUNDING_SCAN_BYTES, ROUNDING_SCAN_FRAMES,
    TICKS_PER_SECOND, presentation_slack, rounding_quantum,
};
pub use picture_grid::{PictureClock, PictureGrid, picture_grid};
pub use range::TimeRange;
