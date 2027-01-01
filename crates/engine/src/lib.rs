//! Player and exporter public API.
//!
//! # `wgpu` interop
//!
//! The default API names no `wgpu` type: hosts lend frames as [`alpha2_render::SourceView`]s
//! through [`FrameProvider`] and get back [`alpha2_render::RenderedTexture`]s and readbacks.
//! Items taking `wgpu` textures (such as rendering into hardware encoder NV12 planes) are
//! documented only with the `wgpu-interop` feature and follow `wgpu`'s major version.

mod audio;
mod bleed;
#[cfg(test)]
mod builtin_effects_tests;
mod capabilities;
mod caption_stack;
mod downmix;
pub mod effect_request;
mod error;
mod error_code;
mod exporter;
pub mod extract;
mod frame;
pub mod frame_store;
mod generated;
mod layers;
mod layout;
pub mod loudness;
mod passthrough;
mod playback;
mod player;
mod policy;
pub mod process;
mod project_cache;
mod quality;
mod schedule;
mod snapshot;
mod text;
mod text_families;

pub use alpha2_layout::{
    Baselines, CanvasRect, LAYOUT_WRAP_SLACK, LayoutBounds, NodeBounds, PictureSize,
    PictureSizeError, TextBounds, measure_layout, measure_text, text_key,
};
pub use audio::{
    AudioCheckpoint, AudioContinuity, AudioNeed, AudioRenderStatus, AudioRenderer, AudioSettling,
    AudioTap, MAX_AUDIO_BLOCK, MAX_AUDIO_TAPS, MAX_SETTLING_SECONDS, NodeLevels, TapPoint,
};
pub use bleed::TextBleed;
pub use capabilities::{
    CAPABILITY_SCHEMA, CAPABILITY_VERSION, CapabilityReport, ColorReport, Feature, GpuMemoryReport,
    GpuReport, PlaybackReport, Runtime,
};
pub use error::{AudioMisfit, EngineError};
pub use error_code::{ErrorCode, gpu_error_of, gpu_fault_of};
pub use exporter::{
    ExportAudioWindow, ExportFrameNeeds, ExportPlaneStep, ExportProgress, ExportStep,
    ExportStepTimings, ExportTextureStep, Exporter, MAX_EXPORT_FRAMES, export_audio_window,
    export_effective_range,
};
pub use frame::{
    Following, FollowingFrame, FrameGraph, FrameNv12Render, FrameProvider, FrameRender,
    FrameRenderer, FrameYuv420pRender, GpuFrameRenderer, RenderReport, check_frame_effects,
};
pub use layers::{Corners, EvaluatedLayer};
pub use layout::PreparedLayout;
pub use passthrough::{PassthroughAudio, PassthroughPlan, PassthroughSegment, passthrough_plan};
pub use playback::{ClockStep, Heard, PlaybackClock, PlaybackPolicy};
pub use player::{PlaybackFrame, Player};
pub use policy::{MissingFramePolicy, color_policy};
pub use project_cache::{StalePresentations, stale_presentations, stale_sources};
pub use quality::QualityProfile;
pub use snapshot::EngineProject;
pub use text::{
    FramesWithText, TextCaster, TextCasters, TextError, TextPixels, TextTexture, TextTextures,
    TextUpload, layout_key,
};
