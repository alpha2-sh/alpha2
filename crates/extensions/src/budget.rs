//! Limits every provider checks before it reads, decodes, or draws a source. A source past one
//! is refused with [`ExtensionError::Budget`], natively and in the browser alike.
//!
//! The limits cover document size ([`document_limit`]), canvas size ([`check_canvas`]), decoded
//! pixels ([`MAX_ANIMATION_PIXELS`], [`MAX_SOURCE_IMAGE_PIXELS`], [`DEFAULT_FRAME_BUDGET`]) and
//! drawing cost ([`MAX_DRAWING`]). Format-specific counts (SVG elements, Lottie draws, dotLottie
//! files) live next to each parser.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use alpha2_model::{
    MAX_LOTTIE_DOCUMENT_BYTES, MAX_PDF_DOCUMENT_BYTES, MAX_PROVIDER_DOCUMENT_BYTES,
    MAX_SVG_DOCUMENT_BYTES, ProviderSource,
};

use crate::api::ExtensionError;

/// Largest canvas side a provider opens, in pixels.
pub const MAX_CANVAS_SIDE: u32 = 16_384;
/// Largest canvas a provider opens, in pixels (8K UHD).
pub const MAX_CANVAS_PIXELS: u64 = 7_680 * 4_320;
/// Most frames an animated image may have.
pub const MAX_ANIMATION_FRAMES: usize = 10_000;
/// Most pixels all of an animated image's frames may cover together. About a thousand 1080p
/// frames, roughly ten seconds of native decoding.
pub const MAX_ANIMATION_PIXELS: u64 = 1 << 31;
/// Decoded bytes an animated source or an image sequence keeps between requests.
pub const DEFAULT_FRAME_BUDGET: usize = 256 * 1024 * 1024;
#[cfg(feature = "svg")]
pub(crate) const MAX_IMAGE_PIXELS: u64 = 1 << 26;
/// Most pixels the raster images inside one source may decode to together. An SVG counts every
/// image draw per render (an image reused through `<use>` counts twice); Lottie counts its assets
/// once at open.
pub const MAX_SOURCE_IMAGE_PIXELS: u64 = 4 * MAX_CANVAS_PIXELS;
/// Most bytes a provider reads of one resource or image sequence frame file.
pub const MAX_RESOURCE_BYTES: u64 = 256 * 1024 * 1024;
/// Most encoded raster bytes the images of one SVG source may hold, counting each copy usvg
/// makes; shared bytes count once.
#[cfg(feature = "svg")]
pub(crate) const MAX_SOURCE_IMAGE_BYTES: u64 = MAX_RESOURCE_BYTES;

/// Most canvases of blended fill one SVG render or Lottie frame may draw. A 1080p canvas of
/// blended fill costs about 4 to 10 ms natively, so this is about 2 s. Opaque fills are not
/// discounted, since whether something above fades is unknown before drawing.
#[cfg(any(feature = "svg", feature = "lottie"))]
pub(crate) const MAX_DRAWING: f64 = 256.0;

/// Blended-fill pixels one pair of edges active in one device row costs tiny-skia's scan
/// conversion, which inserts and sorts a row's edges: 0.26 ns natively against 2.07 ns a pixel.
#[cfg(any(feature = "svg", feature = "lottie"))]
const FILL_PAIR: f64 = 0.13;

/// Blended-fill pixels one edge that is not horizontal costs to build and walk: 0.6 us natively
/// in small shapes, 2 us in one long outline of tiny segments.
#[cfg(any(feature = "svg", feature = "lottie"))]
const FILL_SEGMENT: f64 = 400.0;

/// Blended-fill pixels one dash costs: tiny-skia dashes the whole path before clipping (about
/// 0.22 us a dash natively).
#[cfg(any(feature = "svg", feature = "lottie"))]
const DASH: f64 = 107.0;

/// Gradient stops that cost one blended fill per pixel; tiny-skia's gradient stage walks every
/// stop for each pixel.
#[cfg(any(feature = "svg", feature = "lottie"))]
const STOPS_PER_DRAW: f64 = 12.0;

#[cfg(any(feature = "svg", feature = "lottie"))]
pub(crate) fn gradient_weight(stops: usize) -> f64 {
    if stops <= 2 {
        1.0
    } else {
        #[expect(clippy::cast_precision_loss, reason = "a cost estimate")]
        let stops = stops as f64;
        1.0 + stops / STOPS_PER_DRAW
    }
}

/// Most dashes tiny-skia makes of one path.
#[cfg(any(feature = "svg", feature = "lottie"))]
pub(crate) const MAX_DASHES: f64 = 1_000_000.0;

/// What filling `segments` segments costs, in blended-fill pixels, where `row_pairs` is the sum
/// over device rows of the square of the edges active in that row. A path whose rows are unknown
/// counts all its edges in one row.
#[cfg(any(feature = "svg", feature = "lottie"))]
pub(crate) fn fill_geometry(row_pairs: f64, segments: f64) -> f64 {
    row_pairs * FILL_PAIR + segments * FILL_SEGMENT
}

/// What making `dashes` dashes costs, in blended-fill pixels.
#[cfg(any(feature = "svg", feature = "lottie"))]
pub(crate) fn dash_geometry(dashes: f64) -> f64 {
    dashes.min(MAX_DASHES) * DASH
}

/// The decoded bytes each source that keeps frames may hold, shared by the sources of one host. A
/// source reads it each time it shows a frame, so a change reaches the sources that are open.
#[derive(Clone, Debug)]
pub struct FrameShare(Arc<AtomicUsize>);

impl FrameShare {
    /// A share of `bytes` for each source.
    #[must_use]
    pub fn new(bytes: usize) -> Self {
        Self(Arc::new(AtomicUsize::new(bytes)))
    }

    /// Gives each source `bytes` from its next frame on.
    pub fn set(&self, bytes: usize) {
        self.0.store(bytes, Ordering::Release);
    }

    /// The bytes each source may hold.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
}

impl Default for FrameShare {
    /// [`DEFAULT_FRAME_BUDGET`].
    fn default() -> Self {
        Self::new(DEFAULT_FRAME_BUDGET)
    }
}

/// Minimum canvas an SVG counts as for [`MAX_DRAWING`], since a small icon can still draw many
/// blurs. Lottie uses its own canvas for area because all its layers are frame-sized, and this
/// one for geometry, whose cost does not shrink with the canvas.
#[cfg(any(feature = "svg", feature = "lottie"))]
pub(crate) const FLOOR_CANVAS: f64 = 1920.0 * 1080.0;

/// Most intermediate pixels (layers, masks, tiles, filter results) held at once: 1 GiB of RGBA8.
#[cfg(any(feature = "svg", feature = "lottie"))]
pub(crate) const MAX_HELD_PIXELS: f64 = 268_435_456.0;

/// Refuses a canvas larger than a provider opens.
///
/// # Errors
/// [`ExtensionError::Budget`] or, for an empty canvas,
/// [`ExtensionError::Malformed`].
pub fn check_canvas(width: u32, height: u32) -> Result<(), ExtensionError> {
    if width == 0 || height == 0 {
        return Err(ExtensionError::Malformed("the canvas is empty".into()));
    }
    if width > MAX_CANVAS_SIDE
        || height > MAX_CANVAS_SIDE
        || u64::from(width) * u64::from(height) > MAX_CANVAS_PIXELS
    {
        return Err(ExtensionError::Budget(format!(
            "a {width}x{height} canvas is larger than {MAX_CANVAS_PIXELS} pixels"
        )));
    }
    Ok(())
}

/// The most bytes a provider reads of a source's file, with a name for the file kind; `None` for a
/// source without a file of its own. `head` is the file's start, used to tell a dotLottie ZIP from
/// Lottie JSON.
#[must_use]
pub fn document_limit(source: &ProviderSource, head: &[u8]) -> Option<(usize, &'static str)> {
    match source {
        ProviderSource::Svg => Some((MAX_SVG_DOCUMENT_BYTES, "SVG document")),
        ProviderSource::Lottie { .. } if head.starts_with(b"PK\x03\x04") => {
            Some((MAX_PROVIDER_DOCUMENT_BYTES, "dotLottie package"))
        }
        ProviderSource::Lottie { .. } => Some((MAX_LOTTIE_DOCUMENT_BYTES, "Lottie file")),
        ProviderSource::Pdf { .. } => Some((MAX_PDF_DOCUMENT_BYTES, "PDF document")),
        ProviderSource::AnimatedImage => Some((MAX_PROVIDER_DOCUMENT_BYTES, "animated image")),
        ProviderSource::Exr { .. } => Some((MAX_PROVIDER_DOCUMENT_BYTES, "OpenEXR file")),
        _ => None,
    }
}

/// Refuses a source file of `length` bytes larger than its [`document_limit`].
///
/// # Errors
/// [`ExtensionError::Budget`].
pub fn check_document_size(
    source: &ProviderSource,
    head: &[u8],
    length: u64,
) -> Result<(), ExtensionError> {
    match document_limit(source, head) {
        Some((limit, what)) if length > limit as u64 => Err(ExtensionError::Budget(format!(
            "the {what} is {length} bytes, more than the {limit} a provider reads"
        ))),
        _ => Ok(()),
    }
}

/// Refuses images that together decode to more than [`MAX_SOURCE_IMAGE_PIXELS`].
///
/// # Errors
/// [`ExtensionError::Budget`].
pub fn check_image_pixels(pixels: u64) -> Result<(), ExtensionError> {
    if pixels > MAX_SOURCE_IMAGE_PIXELS {
        return Err(ExtensionError::Budget(format!(
            "its images decode to {pixels} pixels, more than the {MAX_SOURCE_IMAGE_PIXELS} one source may"
        )));
    }
    Ok(())
}
