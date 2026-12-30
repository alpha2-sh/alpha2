//! Extension providers for formats the host's video and image decoders do not read.
//!
//! A provider probes bytes (never a file name) and opens a source that returns frames by source
//! time. The host registers providers in priority order; the engine and renderer never see them.
//! Each format is a cargo feature, and a build without one reports that format as unsupported.

#[cfg(feature = "animated-image")]
mod animated;
mod api;
mod budget;
#[cfg(feature = "exr")]
mod exr;
#[cfg(feature = "latex")]
mod latex;
#[cfg(feature = "lottie")]
mod lottie;
#[cfg(feature = "pdf")]
mod pdf;
mod progress;
#[cfg(any(
    feature = "animated-image",
    feature = "image-sequence",
    feature = "lottie",
    feature = "svg"
))]
mod raster;
mod registry;
#[cfg(feature = "image-sequence")]
mod sequence;
#[cfg(feature = "svg")]
mod svg;
#[cfg(test)]
mod tests;

#[cfg(feature = "animated-image")]
pub use animated::AnimatedImageProvider;
pub use api::{
    ColorOrigin, Diagnostic, ExtensionError, Format, FramePixels, FrameShape, LinearColor,
    MAX_NORMALIZED_DELAY_MS, NORMALIZED_DELAY_MS, NoResources, ProbeReport, ReaderEnd,
    ResourceResolver, SharedResolver, Timing, VisualFrame, VisualProvider, VisualSource,
    premultiply,
};
pub use budget::{
    DEFAULT_FRAME_BUDGET, FrameShare, MAX_ANIMATION_FRAMES, MAX_ANIMATION_PIXELS,
    MAX_CANVAS_PIXELS, MAX_CANVAS_SIDE, MAX_RESOURCE_BYTES, MAX_SOURCE_IMAGE_PIXELS, check_canvas,
    check_document_size, check_image_pixels, document_limit,
};
#[cfg(feature = "exr")]
pub use exr::ExrProvider;
#[cfg(feature = "latex")]
pub use latex::open_latex;
#[cfg(feature = "lottie")]
pub use lottie::LottieProvider;
#[cfg(feature = "pdf")]
pub use pdf::PdfProvider;
pub use progress::{
    BoundedWait, BoundedWaitWatch, CancelCheck, CancelWatch, ProgressWatch, bounded_wait,
    cancel_watch, progressed, watch_bounded_waits, watch_cancel, watch_progress,
};
pub use registry::{OpenSource, Registry, SourceOpener};
#[cfg(feature = "image-sequence")]
pub use sequence::open_sequence;
#[cfg(feature = "svg")]
pub use svg::SvgProvider;
