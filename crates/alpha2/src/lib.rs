//! Public Rust facade for the alpha2 media engine.
//!
//! Re-exports the platform-neutral project, timeline, rendering, playback, and export APIs;
//! host-specific media I/O lives in `alpha2-native` or `alpha2-wasm`.
//!
//! The default API exposes no `wgpu` types. Enable `wgpu-interop` to adopt or hand out `wgpu`
//! handles and re-export `wgpu` as `alpha2::gpu::wgpu`.

/// Audio model and deterministic DSP primitives.
pub use alpha2_audio as audio;
/// Playback, evaluation, and export orchestration.
pub use alpha2_engine as engine;
/// Pure timeline evaluation and edit operations.
pub use alpha2_eval as eval;
/// Deterministic vector geometry and coverage for shapes.
pub use alpha2_geometry as geometry;
/// GPU adapter and device capability boundary.
pub use alpha2_gpu as gpu;
/// Host-independent media vocabulary and decode/encode contracts.
pub use alpha2_media as media;
/// Versioned project document types.
pub use alpha2_model as model;
/// Renderer, effects, and render-graph APIs.
pub use alpha2_render as render;
/// Exact media-time and frame-rate primitives.
pub use alpha2_time as time;

pub use alpha2_engine::extract;
pub use alpha2_engine::{
    EngineProject, ExportStep, Exporter, FrameProvider, FrameRenderer, Player, QualityProfile,
};
pub use alpha2_eval::edit;
pub use alpha2_gpu::{
    GpuAcquisitionStep, GpuContext, GpuDiagnostic, GpuDiagnosticHandler, GpuDiagnosticLog,
    GpuDiagnosticSnapshot, GpuError, GpuErrorKind,
};
pub use alpha2_model::{CURRENT_SCHEMA_VERSION, Project};
pub use alpha2_render::{RenderSize, RenderedTexture, Renderer, SourceView};
pub use alpha2_time::{FrameRate, MediaTime, TimeRange};
