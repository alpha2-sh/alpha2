use std::sync::{Arc, Mutex, PoisonError};

use alpha2_engine::extract::{PassProgress, Stage};
use alpha2_media::CancelToken;

use crate::error::Alpha2Error;
use crate::export::failed;
use crate::session::ProgressFailure;

/// One progress report of an extraction or a processor run.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RunProgressEvent {
    /// Current stage: `"begin"`, `"pass"` or `"end"`.
    pub stage: String,
    /// Zero-based pass index.
    pub pass: u32,
    /// Items delivered in the current pass.
    pub completed: u64,
    /// Expected items in the current pass, when known.
    pub total: Option<u64>,
    /// Ticks covered in the current pass.
    pub covered: u64,
    /// Total ticks in the pass's span.
    pub span: u64,
}

/// Receives the progress of an extraction or a processor run on a library thread.
#[uniffi::export(with_foreign)]
pub trait RunProgress: Send + Sync {
    /// Called as passes and items complete; keep it short.
    ///
    /// # Errors
    /// A failure, or anything the callback throws, stops the run with nothing returned or
    /// published, and its handle's outcome fails with `PROGRESS_CALLBACK_FAILED`.
    fn on_progress(&self, event: RunProgressEvent) -> Result<(), ProgressFailure>;
}

pub(crate) struct ProgressReporter {
    callback: Option<Arc<dyn RunProgress>>,
    failure: Mutex<Option<String>>,
}

impl ProgressReporter {
    pub(crate) const fn new(callback: Option<Arc<dyn RunProgress>>) -> Self {
        Self {
            callback,
            failure: Mutex::new(None),
        }
    }

    pub(crate) fn report(
        &self,
        (stage, pass): (Stage, usize),
        passes: &[PassProgress],
        cancel: &CancelToken,
    ) {
        let Some(callback) = &self.callback else {
            return;
        };
        let progress = passes[pass];
        let event = RunProgressEvent {
            stage: stage.name().to_owned(),
            pass: u32::try_from(pass).unwrap_or(u32::MAX),
            completed: progress.completed,
            total: progress.total,
            covered: progress.covered,
            span: progress.span,
        };
        if let Err(failure) = callback.on_progress(event) {
            self.failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_or_insert_with(|| failure.to_string());
            cancel.cancel();
        }
    }

    pub(crate) fn failure(&self) -> Option<Alpha2Error> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|reason| {
                failed(
                    "PROGRESS_CALLBACK_FAILED",
                    format!("the progress callback failed: {reason}"),
                )
            })
    }
}
