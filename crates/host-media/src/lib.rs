//! Media decoding, encoding, still, probing, recovery, remote reading, and audio host logic
//! shared by every native alpha2 host, with no `FFmpeg`, engine, or GPU dependencies.

#![cfg_attr(target_os = "android", allow(clippy::missing_const_for_thread_local))]

pub mod aac;
pub mod audio_file;
pub mod audio_frames;
mod audio_host;
pub mod audio_stream;
pub mod audio_timeline;
pub mod codecs;
pub mod encode;
pub mod encode_policy;
pub mod encode_watch;
pub mod ends;
pub mod export_policy;
pub mod panic_text;
pub mod parameter_sets;
pub mod partial;
#[cfg(feature = "probe")]
pub mod probe;
pub mod probe_cache;
pub mod rate_control;
pub mod recovery;
mod rematrix;
pub mod remote;
pub mod request_watch;
pub mod reverse_window;
mod sound_lane;
pub mod stills;
mod threads;
pub mod tools;
pub mod video_stream;
pub mod vt_sei;
pub mod watched;

#[cfg(feature = "cpal-host")]
pub use audio_host::{CpalHostError, CpalOutputHost, RealtimeAudioSource};
pub use audio_host::{
    DEFAULT_TRUE_PEAK_CEILING_DBTP, DecodedAudioSources, HostAudioConfig, HostSampleFormat,
    LoudnessOutcome, LoudnessTarget, OfflineAudioError, negotiate_output_config, render_offline,
};
pub use encode_watch::{EncodeCallWatch, watch_encode_calls};
pub use panic_text::panic_text;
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
pub use tools::{
    FrameScore, THUMBNAIL_LUMA_RANGE, choose_thumbnail, downscale_frame, resize_rgba, score_frame,
};
