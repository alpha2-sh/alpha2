//! Reads that stop at a cancel and keep their first failure.

use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use alpha2_media::CancelToken;

/// The first failure of a [`Watched`] source's reads. A parser that drops the failure, or takes it
/// for damage or the end of the file, cannot hide it here.
#[derive(Clone, Debug, Default)]
pub struct ReadFailure(Arc<Mutex<Watch>>);

#[derive(Debug, Default)]
struct Watch {
    cancel: CancelToken,
    failed: bool,
    failure: Option<Error>,
}

impl ReadFailure {
    /// The failure, given once. Reads go on after it.
    #[must_use]
    pub fn take(&self) -> Option<Error> {
        let mut watch = self.watch();
        watch.failed = false;
        watch.failure.take()
    }

    /// Lets `cancel` stop the reads from now on, in place of the cancel before it.
    pub fn stop_at(&self, cancel: &CancelToken) {
        self.watch().cancel = cancel.clone();
    }

    fn watch(&self) -> MutexGuard<'_, Watch> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A source whose reads all fail once one failed, or once the cancel is set.
pub struct Watched<S> {
    inner: S,
    failure: ReadFailure,
}

impl<S> Watched<S> {
    /// `inner`, and where its first failed read is kept.
    pub fn new(inner: S, cancel: &CancelToken) -> (Self, ReadFailure) {
        let failure = ReadFailure::default();
        failure.stop_at(cancel);
        let watched = Self {
            inner,
            failure: failure.clone(),
        };
        (watched, failure)
    }
}

impl<S: Read> Read for Watched<S> {
    fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
        {
            let watch = self.failure.watch();
            if watch.cancel.is_cancelled() {
                return Err(Error::other("cancelled"));
            }
            if watch.failed {
                return Err(Error::other("an earlier read failed"));
            }
        }
        crate::request_watch::beat_request();
        self.inner.read(buffer).map_err(|error| {
            if error.kind() == ErrorKind::Interrupted {
                return error;
            }
            let reported = Error::other(error.to_string());
            let mut watch = self.failure.watch();
            watch.failed = true;
            watch.failure = Some(error);
            reported
        })
    }
}

impl<S: Seek> Seek for Watched<S> {
    fn seek(&mut self, to: SeekFrom) -> Result<u64> {
        self.inner.seek(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailsOnce(bool);

    impl Read for FailsOnce {
        fn read(&mut self, buffer: &mut [u8]) -> Result<usize> {
            if std::mem::take(&mut self.0) {
                return Err(Error::other("the disk is gone"));
            }
            buffer.fill(7);
            Ok(buffer.len())
        }
    }

    #[test]
    fn reads_go_on_once_their_failure_or_their_cancel_is_dealt_with() {
        let first = CancelToken::default();
        let (mut source, failure) = Watched::new(FailsOnce(true), &first);
        let mut byte = [0];
        assert!(source.read(&mut byte).is_err());
        assert!(source.read(&mut byte).is_err());
        let error = failure.take().expect("the first failure");
        assert_eq!(error.to_string(), "the disk is gone");
        assert_eq!(source.read(&mut byte).expect("read"), 1);

        first.cancel();
        assert!(source.read(&mut byte).is_err());
        assert!(failure.take().is_none());
        failure.stop_at(&CancelToken::default());
        assert_eq!(source.read(&mut byte).expect("read"), 1);
    }
}
