//! What a host and its reader write to each other.
//!
//! The host asks one question at a time and the reader ends it with one answer. Before that the
//! reader may only ask for what the document needs besides its own bytes, and for shared memory to
//! put a picture into.

use alpha2_extensions::{Diagnostic, ExtensionError, MAX_CANVAS_PIXELS, ProbeReport, Timing};
use alpha2_host_worker::WireError;
use alpha2_model::ProviderSource;
use serde::{Deserialize, Serialize};

/// Precedes the first frame of a reader.
pub const MAGIC: [u8; 8] = *b"A2READR\n";
/// Changes when a message does.
pub const READER_WIRE_VERSION: u32 = 1;

/// The most bytes one frame carries of a file or a picture.
pub const MAX_PART_BYTES: usize = 8 << 20;
/// The most bytes of one message.
pub const MAX_MESSAGE_BYTES: usize = 32 << 20;
/// The most questions a reader asks before one answer.
pub const MAX_QUESTIONS: usize = 10_000;
/// The most diagnostics one answer holds.
pub const MAX_DIAGNOSTICS: usize = 10_000;
/// The most bytes of text the diagnostics of one answer hold together.
pub const MAX_DIAGNOSTIC_TEXT: usize = 4 << 20;
/// The most bytes of an error's text.
pub const MAX_ERROR_TEXT: usize = 64 << 10;

/// Frame tags, the same in both directions.
pub mod tag {
    /// A message as JSON.
    pub const MESSAGE: u8 = 1;
    /// The next bytes of the file or picture the last message announced.
    pub const BYTES: u8 = 2;
    /// Shared memory the reader writes pictures into.
    pub const REGION: u8 = 3;
    /// Ends the reader.
    pub const SHUTDOWN: u8 = 4;
}

/// What a host writes.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostMessage {
    /// Opens a source, whose bytes follow; closes the one before.
    Open {
        /// The request's number.
        sequence: u32,
        /// The source as the project names it.
        source: ProviderSource,
        /// How many bytes follow; `None` when the source reads no file of its own.
        bytes: Option<u64>,
        /// The decoded bytes the source may keep.
        share: u64,
    },
    /// Draws the open source.
    Render {
        /// The request's number.
        sequence: u32,
        /// The source time, in ticks.
        ticks: i64,
        /// The size to fit.
        fit: (u32, u32),
        /// The decoded bytes the source may keep.
        share: u64,
    },
    /// Asks what the bytes that follow are.
    Probe {
        /// The request's number.
        sequence: u32,
        /// How many bytes follow.
        bytes: u64,
    },
    /// Asks whether the font file that follows can be read.
    Font {
        /// The request's number.
        sequence: u32,
        /// How many bytes follow.
        bytes: u64,
    },
    /// Closes the open source.
    Reset {
        /// The request's number.
        sequence: u32,
    },
    /// The resource the reader asked for follows.
    Resource {
        /// Its length.
        bytes: u64,
    },
    /// The resource the reader asked for cannot be had.
    NoResource {
        /// Why.
        failure: Failure,
    },
    /// The fonts the reader asked for follow, one after another.
    Fonts {
        /// Their lengths.
        lengths: Vec<u64>,
        /// SHA-256 over them.
        digest: String,
    },
    /// The fonts are those the reader holds.
    SameFonts,
    /// There is no shared memory: pictures follow their answers.
    NoRegion,
}

/// What a reader writes.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReaderMessage {
    /// Its first message.
    Hello {
        /// [`READER_WIRE_VERSION`].
        wire: u32,
        /// The version of this crate.
        version: String,
        /// The memory limit in force, in bytes.
        memory_limit: u64,
    },
    /// The source is open.
    Opened {
        /// The request's number.
        sequence: u32,
        /// What it is.
        report: ProbeReport,
        /// The bytes it holds.
        resident: u64,
    },
    /// The picture.
    Drawn {
        /// The request's number.
        sequence: u32,
        /// What it is.
        picture: Picture,
        /// Where its pixels are.
        place: Place,
        /// The bytes the source holds.
        resident: u64,
    },
    /// What the bytes are; `None` when no provider reads them.
    Probed {
        /// The request's number.
        sequence: u32,
        /// The report.
        report: Option<ProbeReport>,
    },
    /// Whether the font file can be read.
    FontRead {
        /// The request's number.
        sequence: u32,
        /// Why not.
        refusal: Option<FontRefusal>,
    },
    /// Nothing is open any more.
    Closed {
        /// The request's number.
        sequence: u32,
        /// The memory in use, without the fonts it keeps.
        live: u64,
    },
    /// The request failed and the reader goes on.
    Failed {
        /// The request's number.
        sequence: u32,
        /// Why.
        failure: Failure,
    },
    /// Asks for a file the document names.
    Need {
        /// The name.
        locator: String,
    },
    /// Asks for the fonts of the document's text.
    NeedFonts {
        /// The digest of the fonts it holds.
        held: Option<String>,
    },
    /// Asks for shared memory.
    NeedRegion {
        /// How much.
        bytes: u64,
    },
}

/// Why a font file cannot be used.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FontRefusal {
    /// The face of the file.
    pub face: u32,
    /// The reason, for a person.
    pub reason: String,
}

/// A frame without its pixels.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Picture {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// How a pixel is stored.
    pub format: PixelLayout,
    /// The source's frame.
    pub index: usize,
    /// The first source time it is shown at, in ticks; `i64::MIN` for the first frame.
    pub start: i64,
    /// The first source time it is no longer shown at, in ticks.
    pub end: Option<i64>,
    /// What the user should know.
    pub diagnostics: Vec<Diagnostic>,
}

impl Picture {
    /// The length of the pixels, or `None` when a canvas cannot be that large.
    #[must_use]
    pub fn byte_len(&self) -> Option<usize> {
        let pixels = u64::from(self.width) * u64::from(self.height);
        (pixels > 0 && pixels <= MAX_CANVAS_PIXELS)
            .then(|| usize::try_from(pixels * self.format.bytes_per_pixel()).ok())
            .flatten()
    }
}

/// How the pixels of [`alpha2_extensions::FramePixels`] cross.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelLayout {
    /// Four bytes a pixel.
    Rgba8,
    /// Four half floats a pixel, in the machine's byte order.
    LinearF16,
}

impl PixelLayout {
    /// The bytes of one pixel.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> u64 {
        match self {
            Self::Rgba8 => 4,
            Self::LinearF16 => 8,
        }
    }
}

/// Where a picture's pixels are.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "at", rename_all = "snake_case")]
pub enum Place {
    /// In the shared memory.
    Region {
        /// The first byte.
        offset: u64,
        /// How many.
        length: u64,
    },
    /// In the frames after the answer.
    Stream {
        /// How many bytes.
        length: u64,
    },
    /// They are those of the answer before.
    Same,
}

/// An [`ExtensionError`] as it crosses.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Failure {
    /// Which.
    pub kind: FailureKind,
    /// Its text or locator.
    pub text: String,
}

/// The errors a provider gives for a file.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    /// [`ExtensionError::Unsupported`].
    Unsupported,
    /// [`ExtensionError::Malformed`].
    Malformed,
    /// [`ExtensionError::Budget`].
    Budget,
    /// [`ExtensionError::MissingResource`].
    MissingResource,
    /// [`ExtensionError::Mismatch`].
    Mismatch,
    /// [`ExtensionError::Cancelled`].
    Cancelled,
}

impl From<&ExtensionError> for Failure {
    fn from(error: &ExtensionError) -> Self {
        let (kind, text) = match error {
            ExtensionError::Unsupported(text) => (FailureKind::Unsupported, text.as_str()),
            ExtensionError::Budget(text) => (FailureKind::Budget, text.as_str()),
            ExtensionError::MissingResource(text) => (FailureKind::MissingResource, text.as_str()),
            ExtensionError::Mismatch(text) => (FailureKind::Mismatch, text.as_str()),
            ExtensionError::Cancelled => (FailureKind::Cancelled, ""),
            ExtensionError::Malformed(text) => (FailureKind::Malformed, text.as_str()),
            other => {
                return Self {
                    kind: FailureKind::Malformed,
                    text: cut(&other.to_string(), MAX_ERROR_TEXT).to_owned(),
                };
            }
        };
        Self {
            kind,
            text: cut(text, MAX_ERROR_TEXT).to_owned(),
        }
    }
}

impl From<Failure> for ExtensionError {
    fn from(failure: Failure) -> Self {
        match failure.kind {
            FailureKind::Unsupported => Self::Unsupported(failure.text),
            FailureKind::Malformed => Self::Malformed(failure.text),
            FailureKind::Budget => Self::Budget(failure.text),
            FailureKind::MissingResource => Self::MissingResource(failure.text),
            FailureKind::Mismatch => Self::Mismatch(failure.text),
            FailureKind::Cancelled => Self::Cancelled,
        }
    }
}

fn cut(text: &str, longest: usize) -> &str {
    &text[..text.floor_char_boundary(longest)]
}

fn diagnostic_text(diagnostic: &Diagnostic) -> usize {
    match diagnostic {
        Diagnostic::MissingFont { families } | Diagnostic::SubstitutedFont { families } => {
            families.len()
        }
        Diagnostic::MissingImage { href } => href.len(),
        Diagnostic::UnsupportedFeature { feature, path, .. } => feature.len() + path.len(),
        Diagnostic::UnreadableImage { href, reason } => href.len() + reason.len(),
        Diagnostic::UnreadableItem { item, reason } => item.len() + reason.len(),
        _ => 0,
    }
}

/// The first of `diagnostics` that one answer may hold.
#[must_use]
pub fn bounded_diagnostics(diagnostics: &[Diagnostic]) -> Vec<Diagnostic> {
    let mut text = 0;
    diagnostics
        .iter()
        .take(MAX_DIAGNOSTICS)
        .take_while(|diagnostic| {
            text += diagnostic_text(diagnostic);
            text <= MAX_DIAGNOSTIC_TEXT
        })
        .cloned()
        .collect()
}

fn check_diagnostics(diagnostics: &[Diagnostic]) -> Result<(), WireError> {
    let text = diagnostics.iter().map(diagnostic_text).sum::<usize>();
    if diagnostics.len() > MAX_DIAGNOSTICS || text > MAX_DIAGNOSTIC_TEXT {
        return Err(malformed("more diagnostics than an answer holds"));
    }
    Ok(())
}

fn check_report(report: &ProbeReport) -> Result<(), WireError> {
    let pixels = u64::from(report.width) * u64::from(report.height);
    if pixels == 0 || pixels > MAX_CANVAS_PIXELS {
        return Err(malformed("a source of an impossible size"));
    }
    let frames = match &report.timing {
        Timing::Frames { durations } => {
            !durations.is_empty()
                && durations.iter().all(|ticks| *ticks > 0)
                && durations
                    .iter()
                    .try_fold(0_i64, |sum, ticks| sum.checked_add(*ticks))
                    .is_some()
        }
        Timing::Rate { frames, .. } => *frames > 0,
        _ => true,
    };
    if !frames {
        return Err(malformed("a source without frames"));
    }
    check_diagnostics(&report.diagnostics)
}

fn malformed(why: &str) -> WireError {
    WireError::Malformed(why.to_owned())
}

/// Reads and checks a reader's message.
///
/// # Errors
/// [`WireError::Malformed`] when no reader of this version writes it.
pub fn parse_reader(payload: &[u8]) -> Result<ReaderMessage, WireError> {
    let message = serde_json::from_slice(payload)
        .map_err(|error| WireError::Malformed(format!("not a reader's message: {error}")))?;
    match &message {
        ReaderMessage::Opened { report, .. }
        | ReaderMessage::Probed {
            report: Some(report),
            ..
        } => check_report(report)?,
        ReaderMessage::Drawn { picture, place, .. } => check_picture(picture, *place)?,
        ReaderMessage::Failed { failure, .. } if failure.text.len() > MAX_ERROR_TEXT => {
            return Err(malformed("an error past its length"));
        }
        ReaderMessage::NeedRegion { bytes } => {
            let largest = MAX_CANVAS_PIXELS * PixelLayout::LinearF16.bytes_per_pixel();
            if *bytes == 0 || *bytes > largest {
                return Err(malformed("shared memory of an impossible size"));
            }
        }
        _ => {}
    }
    Ok(message)
}

fn check_picture(picture: &Picture, place: Place) -> Result<(), WireError> {
    let length = picture
        .byte_len()
        .ok_or_else(|| malformed("a picture of an impossible size"))?;
    let stated = match place {
        Place::Region { length, .. } | Place::Stream { length } => Some(length),
        Place::Same => None,
    };
    if stated.is_some_and(|stated| usize::try_from(stated) != Ok(length)) {
        return Err(malformed("a picture of another length than its size"));
    }
    if picture.end.is_some_and(|end| end <= picture.start) {
        return Err(malformed("a picture that ends before it starts"));
    }
    check_diagnostics(&picture.diagnostics)
}

/// Reads a host's message.
///
/// # Errors
/// [`WireError::Malformed`] when no host of this version writes it.
pub fn parse_host(payload: &[u8]) -> Result<HostMessage, WireError> {
    serde_json::from_slice(payload)
        .map_err(|error| WireError::Malformed(format!("not a host's message: {error}")))
}

#[cfg(test)]
#[path = "protocol_tests.rs"]
mod tests;
