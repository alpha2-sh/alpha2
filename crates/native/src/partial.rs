//! The host-core transactional output, opened for an `FFmpeg` muxer.
pub(crate) use alpha2_host_media::partial::*;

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
        .map_err(|error| encode_adapter_error_at("closing the output", error))
}
