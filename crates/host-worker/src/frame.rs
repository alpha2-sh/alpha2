//! The frames a host and its worker write to each other.

use std::io::{self, Read, Write};

/// The most bytes a host reads looking for a worker's magic: text a test harness or a loader
/// printed before the worker ran.
pub const MAX_PREAMBLE_BYTES: usize = 4096;

/// Why the wire was broken.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    /// The stream ended.
    Closed {
        /// Whether it ended between frames.
        clean: bool,
    },
    /// The frame states a length past the bound.
    Oversized(usize),
    /// The frame cannot be what its tag says, or comes when no such frame may.
    Malformed(String),
    /// Reading or writing failed.
    Io(String),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed { clean: true } => formatter.write_str("the stream ended"),
            Self::Closed { clean: false } => formatter.write_str("a frame was cut short"),
            Self::Oversized(length) => write!(formatter, "a frame of {length} bytes"),
            Self::Malformed(why) => formatter.write_str(why),
            Self::Io(error) => formatter.write_str(error),
        }
    }
}

/// One frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    /// What it is.
    pub tag: u8,
    /// Its bytes.
    pub payload: Vec<u8>,
}

/// Reads one frame of at most `max` payload bytes: a `u32` length, a `u8` tag and the payload,
/// little-endian.
///
/// # Errors
/// [`WireError::Closed`] at the end of the stream, [`WireError::Oversized`] past `max`, or
/// [`WireError::Io`].
pub fn read_frame(reader: &mut impl Read, max: usize) -> Result<Frame, WireError> {
    let mut header = [0; 5];
    let mut filled = 0;
    while filled < header.len() {
        match reader.read(&mut header[filled..]) {
            Ok(0) => return Err(WireError::Closed { clean: filled == 0 }),
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(WireError::Io(error.to_string())),
        }
    }
    let length = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let length = usize::try_from(length).unwrap_or(usize::MAX);
    if length > max {
        return Err(WireError::Oversized(length));
    }
    let mut payload = Vec::new();
    payload
        .try_reserve_exact(length)
        .map_err(|error| WireError::Io(error.to_string()))?;
    reader
        .take(length as u64)
        .read_to_end(&mut payload)
        .map_err(|error| WireError::Io(error.to_string()))?;
    if payload.len() < length {
        return Err(WireError::Closed { clean: false });
    }
    Ok(Frame {
        tag: header[4],
        payload,
    })
}

/// Writes one frame whose payload is the concatenation of `parts`.
///
/// # Errors
/// When writing fails or the payload is longer than a `u32` states.
pub fn write_frame(writer: &mut impl Write, tag: u8, parts: &[&[u8]]) -> io::Result<()> {
    let length = parts.iter().map(|part| part.len()).sum::<usize>();
    let length = u32::try_from(length)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a frame past 4 GiB"))?;
    let mut header = [0; 5];
    header[..4].copy_from_slice(&length.to_le_bytes());
    header[4] = tag;
    writer.write_all(&header)?;
    for part in parts {
        writer.write_all(part)?;
    }
    writer.flush()
}

/// Skips what precedes `magic`, and the magic; at most [`MAX_PREAMBLE_BYTES`] may precede it.
///
/// # Errors
/// [`WireError::Malformed`] when the magic does not come in time, [`WireError::Closed`] when the
/// stream ends first.
pub fn skip_to_magic(reader: &mut impl Read, magic: &[u8; 8]) -> Result<(), WireError> {
    let mut window = [0_u8; 8];
    let mut seen = 0_usize;
    let mut byte = [0];
    while seen < MAX_PREAMBLE_BYTES + magic.len() {
        match reader.read(&mut byte) {
            Ok(0) => return Err(WireError::Closed { clean: true }),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(WireError::Io(error.to_string())),
        }
        window.copy_within(1.., 0);
        window[magic.len() - 1] = byte[0];
        seen += 1;
        if seen >= magic.len() && window == *magic {
            return Ok(());
        }
    }
    Err(WireError::Malformed(format!(
        "no worker magic in the first {MAX_PREAMBLE_BYTES} bytes"
    )))
}
