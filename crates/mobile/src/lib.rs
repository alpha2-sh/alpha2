//! The alpha2 API for iOS and Android apps.
//!
//! Swift and Kotlin bindings are generated from this crate with uniffi. The shape follows the
//! Node client: [`Alpha2::capabilities`], [`Alpha2::conform`], [`Alpha2::export`] and typed
//! [`Alpha2Error`]s with a code. Projects and results cross as JSON, in the desktop host's shapes
//! where it has the call.
//!
//! Long operations run on threads this library owns. uniffi futures cannot be cancelled, so an
//! export returns an [`ExportHandle`] whose [`ExportHandle::cancel`] stops it and whose
//! [`ExportHandle::outcome`] resolves with its outcome. Outputs are written inside the app's sandbox
//! and published atomically; the app moves or shares them.
//!
//! On Android the app calls `Alpha2Android.init(context)` once before anything else; audio output
//! and codec listing need the app context.

// The scaffolding uniffi generates is the crate's FFI boundary, and exported functions receive
// owned values from it.
#![allow(unsafe_code, clippy::needless_pass_by_value)]

uniffi::setup_scaffolding!();

#[cfg(feature = "compose")]
mod compose;
mod conform;
mod diagnostics;
mod edit;
mod effects;
mod error;
// The media pipeline is built everywhere so desktop tests compile it; only platforms with a media
// backend run it.
#[cfg_attr(
    not(any(target_os = "android", target_vendor = "apple")),
    allow(dead_code)
)]
mod export;
mod export_audio;
mod export_options;
mod extract;
#[cfg(test)]
mod extract_cases;
mod frames;
mod job;
mod kept;
mod platform;
mod player;
mod player_events;
#[cfg(feature = "plugins")]
mod plugin;
#[cfg(all(test, feature = "plugins"))]
mod plugin_runs_tests;
mod probe;
mod services;
mod session;
mod stills;
mod surface;
mod waveform;
mod zero_copy;

#[cfg(target_os = "android")]
pub mod android;

#[cfg(all(test, target_vendor = "apple"))]
mod apple_frames_tests;
#[cfg(all(test, any(target_os = "android", target_os = "ios")))]
mod device_tests;

pub use conform::{ConformHandle, ConformRequest};
pub use diagnostics::{DiagnosticListener, ListenerFailure, set_diagnostic_listener};
pub use edit::{EditedProject, apply_edit};
pub use error::{Alpha2Error, EncoderRefusalRecord};
pub use export_audio::{AudioNode, StemRequest, StemTap};
pub use export_options::{AudioQuality, FrameRateValue, LoudnessTarget, VideoQuality};
pub use extract::{
    ExtractAudioBlock, ExtractRequest, ExtractVideoFrame, ExtractionHandle, Extractor,
    ExtractorFailure,
};
pub use frames::{
    FrameEntry, FrameResult, FramesFrom, FramesHandle, FramesListener, FramesRequest, FramesSummary,
};
pub use player::{PlayOptions, Player, PlayerRequest};
pub use player_events::{AudioLevels, AudioNodeLevels, PlayerEvent, PlayerListener};
#[cfg(feature = "plugins")]
pub use plugin::Plugin;
pub use probe::{ProbeHandle, ProbeRequest};
pub use services::TextUnit;
pub use session::{
    Alpha2, EngineConfig, ExportHandle, ExportOutcome, ExportProgress, ExportProgressEvent,
    ExportRequest, FontFile, ProgressFailure, RendererMode, StillEntry, StillSize, StillsRequest,
    VideoDecodeMode, VideoFrameMode,
};
pub use waveform::{Waveform, WaveformHandle, WaveformLevel, WaveformRequest};

/// The library's version.
#[uniffi::export]
#[must_use]
pub fn alpha2_version() -> String {
    env!("CARGO_PKG_VERSION").to_owned()
}

/// Why `project_json` is not a valid alpha2 project, one `path: message` line per error; empty
/// when it is. `diagnose_project` answers the same errors with codes, help and fixes.
#[uniffi::export]
#[must_use]
pub fn validate_project(project_json: String) -> Vec<String> {
    session::project_problems(&project_json)
}
