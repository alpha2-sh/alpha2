//! Host logic shared by every native alpha2 host, with no `FFmpeg` and no platform media API.
//!
//! The desktop host uses its policies, audio windows, cursor rules, providers, partial outputs,
//! plugin runtime, protocol frames and request parsing (`requests`), and decodes and encodes
//! through `FFmpeg` itself. The iOS and Android hosts also run its decode, export and still
//! pipeline over `VideoToolbox` and `MediaCodec`. Project audio rendering needs the `engine`
//! feature, on by default.

// Its thread locals are `const`; clippy misreads the emulated-TLS expansion used on Android.
#![cfg_attr(target_os = "android", allow(clippy::missing_const_for_thread_local))]

pub mod aac;
pub mod audio_file;
pub mod audio_frames;
mod audio_host;
pub mod audio_stream;
pub mod audio_timeline;
#[cfg(feature = "engine")]
pub mod audio_windows;
pub mod codecs;
#[cfg(feature = "engine")]
pub mod cursor;
#[cfg(feature = "effect-requests")]
pub mod effect_request;
pub mod encode;
pub mod encode_policy;
pub mod encode_watch;
#[cfg(feature = "engine")]
pub mod export;
pub mod export_policy;
#[cfg(feature = "engine")]
pub mod extract;
pub mod host_frames;
pub mod panic_text;
pub mod parameter_sets;
pub mod partial;
#[cfg(feature = "plugins")]
pub mod plugins;
#[cfg(all(feature = "engine", feature = "cpal-host"))]
pub mod preview_audio;
#[cfg(feature = "probe")]
pub mod probe;
pub mod probe_cache;
#[cfg(feature = "providers")]
pub mod providers;
pub mod rate_control;
pub mod recovery;
pub mod remote;
pub mod request_watch;
#[cfg(feature = "requests")]
pub mod requests;
pub mod reverse_window;
pub mod stills;
mod threads;
#[cfg(feature = "engine")]
pub mod timeline_audio;
pub mod tools;
pub mod video_stream;
pub mod vt_sei;

#[cfg(feature = "cpal-host")]
pub use audio_host::{CpalHostError, CpalOutputHost, RealtimeAudioSource};
pub use audio_host::{
    DEFAULT_TRUE_PEAK_CEILING_DBTP, DecodedAudioSources, HostAudioConfig, HostSampleFormat,
    LoudnessOutcome, LoudnessTarget, OfflineAudioError, negotiate_output_config, render_offline,
};
#[cfg(feature = "engine")]
pub use audio_host::{
    ProjectAudioRequest, ProjectAudioSources, render_project_audio,
    render_project_audio_normalized, render_project_audio_with_taps,
};
pub use encode_watch::{EncodeCallWatch, watch_encode_calls};
pub use partial::{
    ExistingOutput, OutputTarget, PARTIAL_OUTPUT_IN_USE, PublishReport,
    remove_stale_partial_output, write_png, write_whole,
};
pub use recovery::{
    ConcealedAudioGap, CorruptPacket, DECODE_WORK_LIMIT, DecodeDiagnostic, DecodeDiagnosticCounts,
    DecodeDiagnostics, DecodeFailure, DecodePolicy, DecodeProgressWatch, DroppedAudioOverlap,
    Recovery, VideoRecoveryGap, watch_decode_progress,
};
pub use stills::{DecodedStill, StillFormat, StillInfo, decode_still, probe_still, still_format};
pub use panic_text::panic_text;
pub use tools::{
    FrameScore, THUMBNAIL_LUMA_RANGE, choose_thumbnail, downscale_frame, resize_rgba, score_frame,
};
