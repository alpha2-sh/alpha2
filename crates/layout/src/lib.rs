//! Where alpha2 text and layout boxes lie, without a GPU.
//!
//! A text style or a layout generator's box tree becomes the requests the text host
//! (`alpha2-text`) draws and the rectangles they fill. The engine draws from the same requests
//! and rectangles, so a host without a GPU (a wasm page, the Python package) measures exactly
//! what a render draws. [`json`] writes the measurements in the JSON form every binding
//! returns.

mod fit;
pub mod json;
pub mod layout;
mod report;
mod text;
pub mod text_animation;
mod text_selectors;

use std::fmt;
#[cfg(not(target_arch = "wasm32"))]
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use alpha2_text::{CheckedFont, TextRasterError};

pub use fit::FittedSize;
pub use layout::{
    LAYOUT_WRAP_SLACK, LayoutBounds, LayoutMeasurer, NodeBounds, NodeRects, ResolvedLayout,
    fit_texts, layout_texts, measure_layout, resolve, shape_texts,
};
pub use report::{ClusterReport, LineReport, TextLayoutReport, WordReport, text_layout};
pub use text::{
    ShadowPixels, TextAnimation, TextAt, TextBounds, TextDraw, animated_text_key, fit_text,
    font_pixels, layout_text_key, measure_text, rgba8, run_shadows, shadow_pixels, shaped_key,
    stroke_pixels, text_draw, text_fill, text_height, text_key, text_request, text_request_at,
    text_spans,
};

/// The size in pixels of a picture text and layouts are placed on. Never empty, and within
/// the largest frame the engine draws ([`alpha2_media::MAX_FRAME_DIMENSION`],
/// [`alpha2_media::MAX_FRAME_PIXELS`]).
#[derive(Copy, Clone, Debug, Eq, Hash, PartialEq)]
pub struct PictureSize {
    width: u32,
    height: u32,
}

/// Why a size is not a [`PictureSize`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum PictureSizeError {
    /// A side is zero.
    Empty,
    /// A side, or the area, is larger than any frame the engine draws.
    TooLarge,
}

impl fmt::Display for PictureSizeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Empty => "picture dimensions must be non-zero",
            Self::TooLarge => "picture dimensions exceed the largest frame",
        })
    }
}

impl std::error::Error for PictureSizeError {}

impl PictureSize {
    /// A picture of `width` by `height` pixels.
    ///
    /// # Errors
    /// Returns [`PictureSizeError`] for an empty side or a size larger than any frame.
    pub const fn new(width: u32, height: u32) -> Result<Self, PictureSizeError> {
        if width == 0 || height == 0 {
            Err(PictureSizeError::Empty)
        } else if width > alpha2_media::MAX_FRAME_DIMENSION
            || height > alpha2_media::MAX_FRAME_DIMENSION
            || (width as u64) * (height as u64) > alpha2_media::MAX_FRAME_PIXELS
        {
            Err(PictureSizeError::TooLarge)
        } else {
            Ok(Self { width, height })
        }
    }

    /// Width in pixels.
    #[must_use]
    pub const fn width(self) -> u32 {
        self.width
    }

    /// Height in pixels.
    #[must_use]
    pub const fn height(self) -> u32 {
        self.height
    }

    pub(crate) fn pixels(self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }

    /// The shorter side in pixels, which lengths (font sizes included) are fractions of.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn unit(self) -> f32 {
        self.width.min(self.height) as f32
    }
}

/// A rectangle as fractions of the canvas, y down.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CanvasRect {
    /// Left edge, a fraction of the canvas width.
    pub left: f32,
    /// Top edge, a fraction of the canvas height.
    pub top: f32,
    /// Right edge, a fraction of the canvas width.
    pub right: f32,
    /// Bottom edge, a fraction of the canvas height.
    pub bottom: f32,
}

/// A text's first and last alphabetic baselines, as fractions of the canvas (or picture)
/// height, y down.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Baselines {
    /// The first line's baseline.
    pub first: f32,
    /// The last line's baseline: the first's for one line.
    pub last: f32,
}

/// The longest font file a host reads, in bytes.
pub const MAX_FONT_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// The most bytes the font files a host registers together may have.
pub const MAX_FONT_BYTES: u64 = 1024 * 1024 * 1024;

/// Why a font file could not be registered (`fonts_from_files`).
#[derive(Debug)]
#[non_exhaustive]
pub enum FontFileError {
    /// The file could not be read.
    Read {
        /// The file.
        path: PathBuf,
        /// Why.
        error: std::io::Error,
    },
    /// The file is longer than [`MAX_FONT_FILE_BYTES`].
    TooLarge {
        /// The file.
        path: PathBuf,
        /// Its length in bytes.
        bytes: u64,
    },
    /// The files together are longer than [`MAX_FONT_BYTES`].
    TooLargeTogether {
        /// Their length in bytes.
        bytes: u64,
    },
    /// The caller ended the read.
    Stopped,
    /// The file holds no face the text host draws at `face_index`.
    Invalid {
        /// The file.
        path: PathBuf,
        /// The face, counted from 0 within a collection.
        face_index: u32,
        /// The text host's reason.
        error: TextRasterError,
    },
}

impl fmt::Display for FontFileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, error } => write!(formatter, "font {}: {error}", path.display()),
            Self::TooLarge { path, bytes } => write!(
                formatter,
                "font {}: {bytes} bytes, more than the {MAX_FONT_FILE_BYTES} of one font file",
                path.display()
            ),
            Self::TooLargeTogether { bytes } => write!(
                formatter,
                "the fonts are {bytes} bytes, more than the {MAX_FONT_BYTES} of all font files"
            ),
            Self::Stopped => formatter.write_str("reading the fonts was stopped"),
            Self::Invalid {
                path,
                face_index,
                error,
            } => write!(
                formatter,
                "font {} face {face_index}: {error}",
                path.display()
            ),
        }
    }
}

impl std::error::Error for FontFileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Read { error, .. } => Some(error),
            Self::Invalid { error, .. } => Some(error),
            Self::TooLarge { .. } | Self::TooLargeTogether { .. } | Self::Stopped => None,
        }
    }
}

/// The faces a host registers from a list of font files, and each file's bytes.
#[derive(Clone, Debug)]
pub struct FontFiles {
    /// Every face, in fallback order, sharing its file's bytes.
    pub faces: Vec<CheckedFont>,
    /// Each file's bytes, read once, in the order given.
    pub bytes: Vec<Arc<[u8]>>,
}

/// Loads the fonts at `paths` in fallback order, as a host registers them.
///
/// Each file's family is its file stem. Every face of a collection is registered in order,
/// sharing the file's bytes, so its weights can be matched. A measurement and a render given
/// the same paths draw with the same faces.
///
/// `step` is called before each read and may end it.
///
/// # Errors
/// As [`font_file_bytes`] and [`fonts_from_bytes`].
#[cfg(not(target_arch = "wasm32"))]
pub fn fonts_from_files(
    paths: &[impl AsRef<Path>],
    step: impl FnMut() -> ControlFlow<()>,
) -> Result<FontFiles, FontFileError> {
    fonts_from_bytes(paths, font_file_bytes(paths, step)?)
}

/// The bytes of the font files at `paths`, in order. `step` is called before each read and may end
/// it.
///
/// # Errors
/// [`FontFileError::Read`] for the first file that cannot be read or is not a regular file,
/// [`FontFileError::TooLarge`] and [`FontFileError::TooLargeTogether`] before any file is read, and
/// [`FontFileError::Stopped`] when `step` says so.
#[cfg(not(target_arch = "wasm32"))]
pub fn font_file_bytes(
    paths: &[impl AsRef<Path>],
    mut step: impl FnMut() -> ControlFlow<()>,
) -> Result<Vec<Arc<[u8]>>, FontFileError> {
    let unread = |path: &Path, error| FontFileError::Read {
        path: path.to_owned(),
        error,
    };
    let too_large = |path: &Path, bytes| FontFileError::TooLarge {
        path: path.to_owned(),
        bytes,
    };
    let mut total = 0_u64;
    for path in paths {
        let path = path.as_ref();
        let length = alpha2_os::regular_length(path).map_err(|error| unread(path, error))?;
        if length > MAX_FONT_FILE_BYTES {
            return Err(too_large(path, length));
        }
        total = total.saturating_add(length);
    }
    if total > MAX_FONT_BYTES {
        return Err(FontFileError::TooLargeTogether { bytes: total });
    }
    let mut left = MAX_FONT_BYTES;
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let path = path.as_ref();
        let bytes = alpha2_os::read_regular(path, left.min(MAX_FONT_FILE_BYTES), &mut step)
            .map_err(|error| match error {
                alpha2_os::RegularReadError::TooLong(length) => too_large(path, length),
                alpha2_os::RegularReadError::Stopped => FontFileError::Stopped,
                alpha2_os::RegularReadError::Io(error) => unread(path, error),
            })?;
        left -= bytes.len() as u64;
        files.push(bytes);
    }
    Ok(files)
}

/// The faces in `files`, the bytes of the font files at `paths`.
///
/// # Errors
/// [`FontFileError::Invalid`] for the first file that holds no face the text host draws.
pub fn fonts_from_bytes(
    paths: &[impl AsRef<Path>],
    files: Vec<Arc<[u8]>>,
) -> Result<FontFiles, FontFileError> {
    let mut fonts = Vec::with_capacity(paths.len());
    for (path, bytes) in paths.iter().zip(&files) {
        let path = path.as_ref();
        let family = path
            .file_stem()
            .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
        let faces =
            alpha2_text::check_font_file(&family, bytes).map_err(|(face_index, error)| {
                FontFileError::Invalid {
                    path: path.to_owned(),
                    face_index,
                    error,
                }
            })?;
        fonts.extend(faces);
    }
    Ok(FontFiles {
        faces: fonts,
        bytes: files,
    })
}

#[cfg(test)]
mod tests;
