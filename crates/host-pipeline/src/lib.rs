//! Engine-coupled pipeline logic shared by native alpha2 hosts: decode cursors, audio windows,
//! providers, project audio mixing, extraction, preview audio, and export orchestration.

mod audio_ahead;
pub mod audio_windows;
pub mod cursor;
pub mod export;
pub mod extract;
#[cfg(feature = "cpal-host")]
pub mod preview_audio;
mod project_audio;
#[cfg(feature = "providers")]
pub mod providers;
pub mod text_file;
mod threads;
pub mod timeline_audio;

pub use audio_ahead::{AheadBlock, AudioAhead};
pub use project_audio::{
    ProjectAudioError, ProjectAudioRequest, ProjectAudioSources, SettledAudio, measure_loudness,
    render_project_audio, render_project_audio_normalized, render_project_audio_with_taps,
    search_project_audio, settle_project_audio,
};
