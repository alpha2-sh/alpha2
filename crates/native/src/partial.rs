//! The host-core transactional output, opened for an `FFmpeg` muxer.
pub(crate) use alpha2_host_media::partial::*;

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use alpha2_ffmpeg_bridge::{CreateOutputError, OutputFile};
use alpha2_media::{CancelToken, Container, EncodeError};

use crate::convert::{encode_adapter_error, encode_adapter_error_at};
use crate::encode::beat_encode_call;

/// Opens `partial`'s write path for the muxer of `container`. The output must drop before
/// `partial` so the file is closed before it is moved or removed.
///
/// # Errors
/// When the path is not UTF-8 or has a NUL byte, or the muxer cannot be created.
pub(crate) fn open_muxer(
    partial: &PartialOutput,
    container: Container,
) -> Result<OutputFile, EncodeError> {
    OutputFile::create(partial.write_path(), crate::convert::muxer_name(container)).map_err(
        |error| match error {
            CreateOutputError::Path(error) => EncodeError::Output(format!("output path {error}")),
            CreateOutputError::Ffmpeg(error) => EncodeError::Output(error.to_string()),
        },
    )
}

pub(crate) fn close_muxer(
    output: &mut Option<OutputFile>,
    partial: &mut PartialOutput,
    cancel: &CancelToken,
) -> Result<(), EncodeError> {
    let mut output = output
        .take()
        .ok_or_else(|| EncodeError::Adapter("muxer is already closed".into()))?;
    let has_front_index = [Container::Mp4, Container::Mov]
        .map(crate::convert::muxer_name)
        .contains(&output.oformat().name());
    beat_encode_call();
    let mut counted_to = None;
    let mut synced = Ok(());
    let trailer = output.write_trailer_with(&mut |position| {
        beat_encode_call();
        let moved = position.saturating_sub(counted_to.unwrap_or(position));
        counted_to = Some(position);
        if synced.is_ok() {
            synced = partial.wrote(moved);
        }
        synced.is_err() || cancel.is_cancelled()
    });
    if cancel.is_cancelled() {
        return Err(EncodeError::Cancelled);
    }
    synced?;
    trailer.map_err(encode_adapter_error)?;
    beat_encode_call();
    output
        .close()
        .map_err(|error| encode_adapter_error_at("closing the output", error))?;
    // `FFmpeg` returns success when a read fails while it moves the packets.
    if has_front_index {
        check_front_index(partial.write_path())?;
    }
    Ok(())
}

pub(crate) fn check_front_index(path: &Path) -> Result<(), EncodeError> {
    let refused =
        |reason: &str| EncodeError::Output(format!("moving the index to the front: {reason}"));
    let failed = |error: std::io::Error| refused(&error.to_string());
    let mut file = std::fs::File::open(path).map_err(failed)?;
    let length = file.metadata().map_err(failed)?.len();
    let mut index_seen = false;
    let mut at = 0;
    while at < length {
        file.seek(SeekFrom::Start(at)).map_err(failed)?;
        let mut header = [0; 16];
        let header_length = usize::try_from(length - at).unwrap_or(16).min(16);
        file.read_exact(&mut header[..header_length])
            .map_err(failed)?;
        let [a, b, c, d, kind @ .., _, _, _, _, _, _, _, _] = header;
        let size = match u32::from_be_bytes([a, b, c, d]) {
            0 => length - at,
            1 => {
                let [_, _, _, _, _, _, _, _, large @ ..] = header;
                u64::from_be_bytes(large)
            }
            size => u64::from(size),
        };
        if size < 8 || size > length - at {
            return Err(refused(&format!(
                "the box at {at} is {size} bytes long in a file of {length}"
            )));
        }
        match &kind {
            b"moov" => index_seen = true,
            b"mdat" if !index_seen => return Err(refused("the packets come first")),
            _ => {}
        }
        at += size;
    }
    if index_seen {
        Ok(())
    } else {
        Err(refused("the file has no index"))
    }
}
