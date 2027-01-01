//! Still pictures read from files and remote sources, and as one-frame streams.

use std::io::{Read, Seek};
use std::path::Path;

use alpha2_media::stills::{
    MAX_STILL_FILE_BYTES, StillInfo, decode_still, probe_still_from, still_format,
};
use alpha2_media::{
    CancelToken, DecodeError, DecodeEvent, DecodeRequest, DecodeResult, DecodedVideoFrame, Decoder,
    SampleAspectRatio, StreamInfo, StreamKind,
};

/// Reads the still at `path` whole; `None` when it is no PNG, JPEG or WebP.
///
/// # Errors
/// [`DecodeError::Unsupported`] for a file larger than [`MAX_STILL_FILE_BYTES`], refused before
/// it is read; [`DecodeError::Adapter`] for read failures.
pub fn read_still(path: &Path) -> Result<Option<Vec<u8>>, DecodeError> {
    read_still_within(path, MAX_STILL_FILE_BYTES)
}

fn read_still_within(path: &Path, max_bytes: u64) -> Result<Option<Vec<u8>>, DecodeError> {
    let failed = |error: std::io::Error| read_failed(&error);
    let mut file = std::fs::File::open(path).map_err(failed)?;
    let mut bytes = Vec::with_capacity(12);
    (&mut file)
        .take(12)
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    if still_format(&bytes).is_none() {
        return Ok(None);
    }
    let length = file.metadata().map_err(failed)?.len();
    if length > max_bytes {
        return Err(too_large(length, max_bytes));
    }
    bytes.reserve(usize::try_from(length).unwrap_or(0));
    file.take((max_bytes + 1).saturating_sub(bytes.len() as u64))
        .read_to_end(&mut bytes)
        .map_err(failed)?;
    if bytes.len() as u64 > max_bytes {
        return Err(too_large(bytes.len() as u64, max_bytes));
    }
    Ok(Some(bytes))
}

fn too_large(length: u64, max_bytes: u64) -> DecodeError {
    DecodeError::Unsupported(format!(
        "a {length}-byte still is larger than the {max_bytes} bytes a still may be"
    ))
}

/// Reads a still's facts as [`probe_still_from`] does.
///
/// # Errors
/// As [`probe_still_from`], with a remote reader's own failure as
/// [`decode_error`](crate::remote::decode_error) reads it.
pub fn probe_still_file<R: Read + Seek>(file: &mut R) -> Result<StillInfo, DecodeError> {
    probe_still_from(file, crate::remote::decode_error)
}

fn read_failed(error: &std::io::Error) -> DecodeError {
    crate::remote::decode_error(error)
        .unwrap_or_else(|| DecodeError::Adapter(format!("cannot read the file: {error}")))
}

fn not_a_still() -> DecodeError {
    DecodeError::Unsupported("not a PNG, JPEG or WebP picture".into())
}

/// A still as a one-frame video stream at time zero, for hosts that open every visual source as
/// a [`Decoder`].
#[derive(Debug)]
pub struct StillStream {
    frame: DecodedVideoFrame,
    info: [StreamInfo; 1],
    given: bool,
}

impl StillStream {
    /// Decodes the still at `path`.
    ///
    /// # Errors
    /// What [`decode_still`] refuses; read failures.
    pub fn open(path: &Path) -> Result<Self, DecodeError> {
        let bytes = read_still(path)?.ok_or_else(not_a_still)?;
        let still = decode_still(&bytes)?;
        let info = StreamInfo {
            index: 0,
            kind: StreamKind::Video,
            codec: still.info.format.as_str().to_lowercase(),
            duration: None,
            dimensions: Some((still.info.width, still.info.height)),
            container_crop: alpha2_media::ContainerCrop::default(),
            frame_rate: None,
            sample_rate: None,
            channels: None,
            orientation: still.info.orientation,
            sample_aspect_ratio: SampleAspectRatio::default(),
            color: None,
            frame_bytes: None,
            alpha: still.info.alpha,
            language: None,
            title: None,
        };
        Ok(Self {
            frame: still.into_video_frame(),
            info: [info],
            given: false,
        })
    }
}

impl Decoder for StillStream {
    fn streams(&self) -> &[StreamInfo] {
        &self.info
    }

    fn flush(&mut self) -> Result<(), DecodeError> {
        Ok(())
    }

    fn seek(
        &mut self,
        request: DecodeRequest,
        cancel: &CancelToken,
    ) -> Result<DecodeResult, DecodeError> {
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        self.given = true;
        Ok(DecodeResult {
            request,
            event: DecodeEvent::Video(self.frame.clone()),
        })
    }

    fn decode_next(&mut self, cancel: &CancelToken) -> Result<DecodeEvent, DecodeError> {
        if cancel.is_cancelled() {
            return Err(DecodeError::Cancelled);
        }
        if std::mem::replace(&mut self.given, true) {
            return Ok(DecodeEvent::EndOfStream);
        }
        Ok(DecodeEvent::Video(self.frame.clone()))
    }
}

#[cfg(test)]
#[path = "stills_tests.rs"]
mod tests;
