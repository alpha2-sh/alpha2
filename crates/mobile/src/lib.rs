//! `UniFFI` bindings for the alpha2 mobile API on iOS (Swift) and Android (Kotlin).
//!
//! Mirrors the desktop host operations (`capabilities`, `conform`, `export`, `still`, `extract`)
//! with JSON payloads and typed [`Alpha2Error`] codes; see `docs/mobile.md`.
//!
//! Long operations return cancellable handles ([`ExportHandle`]). On Android, apps must call
//! `Alpha2Android.init(context)` before use.

// The scaffolding uniffi generates is the crate's FFI boundary, and exported functions receive
// owned values from it.
#![allow(unsafe_code, clippy::needless_pass_by_value)]

uniffi::setup_scaffolding!();

#[cfg(feature = "compose")]
mod compose;
mod conform;
mod covers;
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
mod export_lanes;
mod export_options;
mod extract;
#[cfg(test)]
mod extract_cases;
mod frames;
mod handover;
mod inputs;
mod job;
mod kept;
#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
mod lossy;
#[cfg(test)]
mod measurements;
mod notes;
#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
mod own_process;
mod platform;
mod player;
mod player_events;
#[cfg(feature = "plugins")]
mod plugin;
#[cfg(all(test, feature = "plugins"))]
mod plugin_runs_tests;
mod probe;
#[cfg(feature = "plugins")]
mod process;
mod project_update;
mod run_progress;
mod samples;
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
mod device_mix_tests;
#[cfg(all(test, any(target_os = "android", target_os = "ios")))]
mod device_tests;
#[cfg(all(test, target_os = "linux"))]
mod lost_device_tests;
#[cfg(all(test, target_os = "linux"))]
mod x11;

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
pub use player_events::{
    AudioLevels, AudioNodeLevels, PlayerEvent, PlayerEventReader, PlayerListener,
};
#[cfg(feature = "linked-plugins")]
pub use plugin::LinkedPluginEntry;
#[cfg(feature = "plugins")]
pub use plugin::{
    Plugin, PluginV1, SelectedArtifact, StaticPluginRegistry, register_static_plugin,
};
pub use probe::{ProbeHandle, ProbeRequest};
#[cfg(feature = "plugins")]
pub use process::{ProcessHandle, ProcessRequest};
pub use project_update::ProjectPart;
pub use run_progress::{RunProgress, RunProgressEvent};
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
