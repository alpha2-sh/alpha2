//! Exports driven on the host's own threads: frame needs, decoded sources, the store the
//! renderer reads, and the encoder sink.

mod ahead;
mod budget;
mod prepare;
mod run;

pub use ahead::{BoxedOpener, SharedOpener};
pub use alpha2_host_media::encode::{PlaneBuffer, SinkLender, VideoSink};
pub use budget::{FrameBudget, MIN_FRAME_BYTES, result_cache_bytes};
pub use prepare::{
    GpuSource, SurfaceImport, SurfaceImportError, prepare_cpu, prepare_gpu, prepare_gpu_planes,
    shown_shape,
};
pub use run::{
    EncoderTargets, ExportError, ExportHost, ExportRenderer, ExportedVideo, LentPlanes,
    MAX_EXPORT_REFILLS, SourceError, SourceFrame, SourceFrameCache, SourceFrames, SourceStream,
    StreamSources, SurfaceFrame, export_video,
};
