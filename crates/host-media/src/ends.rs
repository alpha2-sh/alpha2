//! Where a file and each of its tracks end, measured from their packets.

use std::io::{Read, Seek, SeekFrom};

use alpha2_container::{ContainerReader, DemuxError, TrackKind};
use alpha2_media::{CancelToken, DecodeError};
use alpha2_time::MediaTime;

use crate::remote::SourceLocation;
use crate::video_stream::to_media_time;

/// The longest remote file read whole for its length, when only its frames tell it (raw AAC, MP3
/// without a frame count). A longer one has no length.
pub const MAX_COUNTED_REMOTE_BYTES: u64 = 64 * 1024 * 1024;

/// The largest integer a JSON reader keeps exactly.
const MAX_STORED_TICKS: i64 = (1 << 53) - 1;

/// Where a file ends on its own timeline: the end of the last packet presented.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MediaEnds {
    /// The latest end over the video and audio tracks. `None` when a track could not be measured,
    /// or the end is not after zero.
    pub file: Option<MediaTime>,
    /// Each track's end in container order. `None` for other kinds, for a track that shows no
    /// packet, and for one that could not be measured.
    pub tracks: Vec<Option<MediaTime>>,
}

/// Measures where `source` ends.
///
/// # Errors
/// [`DecodeError::Unsupported`] for a container this layer does not read,
/// [`DecodeError::Cancelled`] once `cancel` is set, and read failures.
pub fn media_ends(source: &SourceLocation, cancel: &CancelToken) -> Result<MediaEnds, DecodeError> {
    let mut reader = open_cancellable(source, cancel).map_err(|error| failure(error, cancel))?;
    let counted = match source {
        SourceLocation::File(_) => u64::MAX,
        SourceLocation::Remote(_) => MAX_COUNTED_REMOTE_BYTES,
    };
    let length = source
        .byte_length()
        .map_err(|error| failure(error.into(), cancel))?;
    reader_ends(reader.as_mut(), length <= counted).map_err(|error| failure(error, cancel))
}

pub(crate) fn open_cancellable(
    source: &SourceLocation,
    cancel: &CancelToken,
) -> Result<Box<dyn ContainerReader>, DemuxError> {
    let cancel = cancel.clone();
    match source {
        SourceLocation::File(path) => alpha2_container::open_source(Box::new(Cancellable {
            inner: std::fs::File::open(path)?,
            cancel,
        })),
        SourceLocation::Remote(object) => alpha2_container::open_source(Box::new(Cancellable {
            inner: object.reader(),
            cancel,
        })),
    }
}

pub(crate) fn reader_ends(
    reader: &mut dyn ContainerReader,
    may_read_every_frame: bool,
) -> Result<MediaEnds, DemuxError> {
    let mut ends = MediaEnds::default();
    let mut measured = true;
    for track in reader.tracks().to_vec() {
        let end = if track.kind == TrackKind::Other {
            None
        } else if !may_read_every_frame && reader.end_needs_every_frame() {
            measured = false;
            None
        } else {
            match reader.presented_end(track.id) {
                Ok(end) => end,
                Err(DemuxError::Io(error)) if error.kind() != std::io::ErrorKind::UnexpectedEof => {
                    return Err(DemuxError::Io(error));
                }
                Err(_) => {
                    measured = false;
                    None
                }
            }
        };
        ends.tracks
            .push(end.map(|end| to_media_time(end, track.timescale)));
    }
    ends.file = ends
        .tracks
        .iter()
        .flatten()
        .max()
        .copied()
        .filter(|end| measured && (1..=MAX_STORED_TICKS).contains(&end.ticks()));
    Ok(ends)
}

fn failure(error: DemuxError, cancel: &CancelToken) -> DecodeError {
    if cancel.is_cancelled() {
        return DecodeError::Cancelled;
    }
    if let DemuxError::Io(error) = &error
        && let Some(error) = crate::remote::decode_error(error)
    {
        return error;
    }
    error.into()
}

struct Cancellable<S> {
    inner: S,
    cancel: CancelToken,
}

impl<S: Read> Read for Cancellable<S> {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(std::io::Error::other("cancelled"));
        }
        crate::request_watch::beat_request();
        self.inner.read(buffer)
    }
}

impl<S: Seek> Seek for Cancellable<S> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(to)
    }
}

#[cfg(test)]
#[path = "ends_tests.rs"]
mod tests;
