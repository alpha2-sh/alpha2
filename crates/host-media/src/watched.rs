//! Reads that stop at a cancel and keep their first failure.

use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom};
use std::sync::{Arc, Mutex, PoisonError};

use alpha2_media::CancelToken;

/// The first failure of a [`Watched`] source's reads. A parser that drops the failure, or takes it
/// for damage or the end of the file, cannot hide it here.
#[derive(Clone, Debug, Default)]
pub struct ReadFailure(Arc<Mutex<Option<Error>>>);

impl ReadFailure {
    /// The failure, given once.
    #[must_use]
    pub fn take(&self) -> Option<Error> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// A source whose reads all fail once one failed, or once the cancel is set.
pub struct Watched<S> {
    inner: S,
    cancel: CancelToken,
    failed: bool,
    failure: ReadFailure,
}

impl<S> Watched<S> {
    /// `inner`, and where its first failed read is kept.
    pub fn new(inner: S, cancel: &CancelToken) -> (Self, ReadFailure) {
        let failure = ReadFailure::default();
        let watched = Self {
            inner,
            cancel: cancel.clone(),
            failed: false,
            failure: failure.clone(),
        };
        (watched, failure)
    }
}

impl<S: Read> Read for Watched<S> {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(Error::other("cancelled"));
        }
        if self.failed {
            return Err(Error::other("an earlier read failed"));
        }
        crate::request_watch::beat_request();
        self.inner.read(buffer).map_err(|error| {
            if error.kind() == ErrorKind::Interrupted {
                return error;
            }
            let reported = Error::other(error.to_string());
            self.failed = true;
            *self
                .failure
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(error);
            reported
        })
    }
}

impl<S: Seek> Seek for Watched<S> {
    fn seek(&mut self, to: SeekFrom) -> Result<u64> {
        self.inner.seek(to)
    }
}
