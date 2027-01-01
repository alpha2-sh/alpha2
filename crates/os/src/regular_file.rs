//! Opening and reading a file that somebody else named.

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;

const CHUNK: usize = 1 << 20;

/// Why [`read_regular`] or [`read_shared`] gave no bytes.
#[derive(Debug)]
pub enum RegularReadError {
    /// More bytes than the limit: the file's length, or for a file that grew while it was read
    /// one byte past the limit.
    TooLong(u64),
    /// The caller's `step` ended the read.
    Stopped,
    /// The file could not be opened or read, or it is not a regular file.
    Io(io::Error),
}

impl std::fmt::Display for RegularReadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLong(length) => write!(formatter, "{length} bytes are too many to read"),
            Self::Stopped => formatter.write_str("the read was stopped"),
            Self::Io(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for RegularReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::TooLong(_) | Self::Stopped => None,
        }
    }
}

impl From<io::Error> for RegularReadError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn regular(metadata: &Metadata) -> io::Result<()> {
    if metadata.is_file() {
        Ok(())
    } else {
        Err(not_regular())
    }
}

fn not_regular() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not a regular file")
}

/// The length in bytes of the regular file at `path`, which is not opened.
///
/// # Errors
/// [`io::ErrorKind::InvalidInput`] for a device, a pipe or a directory, and when `path` cannot be
/// looked at.
pub fn regular_length(path: &Path) -> io::Result<u64> {
    let metadata = std::fs::metadata(path).map_err(device_error)?;
    regular(&metadata)?;
    Ok(metadata.len())
}

/// Opens the regular file at `path` for reading. Anything else is refused before it is opened,
/// and never waited for.
///
/// # Errors
/// [`io::ErrorKind::InvalidInput`] for a device, a pipe or a directory, and when the file cannot
/// be opened.
pub fn open_regular(path: &Path) -> io::Result<File> {
    regular_length(path)?;
    let file = open_without_waiting(path)?;
    regular(&file.metadata()?)?;
    Ok(file)
}

#[cfg(unix)]
use crate::unix::open_without_waiting;

#[cfg(not(unix))]
fn open_without_waiting(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Windows answers a question for the metadata of a device with `ERROR_INVALID_FUNCTION`.
#[cfg(windows)]
fn device_error(error: io::Error) -> io::Error {
    const ERROR_INVALID_FUNCTION: i32 = 1;
    if error.raw_os_error() == Some(ERROR_INVALID_FUNCTION) {
        not_regular()
    } else {
        error
    }
}

#[cfg(not(windows))]
const fn device_error(error: io::Error) -> io::Error {
    error
}

/// Reads the regular file at `path` whole into one shared buffer. `step` is called before each
/// read of at most 1 MiB and may end it.
///
/// # Errors
/// [`RegularReadError::TooLong`] for a file of more than `limit` bytes, from its length before it
/// is read, [`RegularReadError::Stopped`] when `step` says so, and as [`open_regular`].
pub fn read_regular(
    path: &Path,
    limit: u64,
    step: impl FnMut() -> ControlFlow<()>,
) -> Result<Arc<[u8]>, RegularReadError> {
    let file = open_regular(path)?;
    let length = file.metadata()?.len();
    read_shared(file, length, limit, step)
}

/// Reads `reader` to its end into one shared buffer, allocated once when it holds `length` bytes.
/// `step` is called before each read of at most 1 MiB and may end it.
///
/// # Errors
/// [`RegularReadError::TooLong`] past `limit` bytes, before reading when `length` says so,
/// [`RegularReadError::Stopped`] when `step` says so, and what the reader fails with.
pub fn read_shared(
    mut reader: impl Read,
    length: u64,
    limit: u64,
    mut step: impl FnMut() -> ControlFlow<()>,
) -> Result<Arc<[u8]>, RegularReadError> {
    if length > limit {
        return Err(RegularReadError::TooLong(length));
    }
    let size = usize::try_from(length).map_err(|_| RegularReadError::TooLong(length))?;
    let mut bytes = std::iter::repeat_n(0, size).collect::<Arc<[u8]>>();
    let mut filled = 0;
    if let Some(buffer) = Arc::get_mut(&mut bytes) {
        while filled < size {
            let end = size.min(filled + CHUNK);
            let read = read_chunk(&mut reader, &mut buffer[filled..end], &mut step)?;
            if read == 0 {
                break;
            }
            filled += read;
        }
    }
    if filled < size {
        return Ok(Arc::from(&bytes[..filled]));
    }
    let mut grown = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let read = read_chunk(&mut reader, &mut chunk, &mut step)?;
        if read == 0 {
            break;
        }
        grown.extend_from_slice(&chunk[..read]);
        if length + grown.len() as u64 > limit {
            return Err(RegularReadError::TooLong(limit.saturating_add(1)));
        }
    }
    if grown.is_empty() {
        return Ok(bytes);
    }
    Ok(Arc::from([&bytes[..], &grown].concat()))
}

fn read_chunk(
    reader: &mut impl Read,
    buffer: &mut [u8],
    step: &mut impl FnMut() -> ControlFlow<()>,
) -> Result<usize, RegularReadError> {
    loop {
        if step().is_break() {
            return Err(RegularReadError::Stopped);
        }
        match reader.read(buffer) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            read => return Ok(read?),
        }
    }
}

#[cfg(test)]
#[path = "regular_file_tests.rs"]
mod tests;
