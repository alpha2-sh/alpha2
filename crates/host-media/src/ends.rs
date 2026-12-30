//! Where a file and each of its tracks end, measured from their packets.

use alpha2_container::{ContainerReader, DemuxError, Source, TrackKind};
use alpha2_media::{CancelToken, DecodeError};
use alpha2_time::MediaTime;

use crate::remote::SourceLocation;
use crate::video_stream::to_media_time;
use crate::watched::Watched;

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

/// Measures where `source` ends. `None` for a file this layer does not read.
///
/// # Errors
/// [`DecodeError::Cancelled`] once `cancel` is set, and a failed read.
pub fn media_ends(
    source: &SourceLocation,
    cancel: &CancelToken,
) -> Result<Option<MediaEnds>, DecodeError> {
    let length = source.byte_length().map_err(|error| unread(&error))?;
    match source {
        SourceLocation::File(path) => {
            let file = std::fs::File::open(path).map_err(|error| unread(&error))?;
            source_ends(file, true, cancel)
        }
        SourceLocation::Remote(object) => {
            source_ends(object.reader(), length <= MAX_COUNTED_REMOTE_BYTES, cancel)
        }
    }
}

fn source_ends(
    source: impl Source + 'static,
    may_read_every_frame: bool,
    cancel: &CancelToken,
) -> Result<Option<MediaEnds>, DecodeError> {
    let (source, failure) = Watched::new(source, cancel);
    let ends = alpha2_container::open_source(Box::new(source))
        .and_then(|mut reader| reader_ends(reader.as_mut(), may_read_every_frame));
    if cancel.is_cancelled() {
        return Err(DecodeError::Cancelled);
    }
    match (failure.take(), ends) {
        (Some(error), _) => Err(unread(&error)),
        (None, ends) => Ok(ends.ok()),
    }
}

fn unread(error: &std::io::Error) -> DecodeError {
    crate::remote::decode_error(error)
        .unwrap_or_else(|| DecodeError::Adapter(format!("cannot read the file: {error}")))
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

#[cfg(test)]
#[path = "ends_tests.rs"]
mod tests;
