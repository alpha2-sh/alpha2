//! What a host watches a long provider call for: progress, so a watchdog can tell slow from stuck,
//! and a cancel, so the call ends before its result is ready.
//!
//! Both watches are thread-local, so a provider needs no handle to them.

use std::cell::RefCell;
use std::sync::Arc;

use crate::ExtensionError;

/// Answers whether the caller of a provider no longer wants its result.
pub type CancelCheck = Arc<dyn Fn() -> bool + Send + Sync>;

thread_local! {
    static PROGRESS: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static CANCEL: RefCell<Option<CancelCheck>> = const { RefCell::new(None) };
}

/// Calls `progressed` each time a provider call on this thread gets further, until the watch drops.
pub fn watch_progress(progressed: impl Fn() + 'static) -> ProgressWatch {
    let previous = PROGRESS.with(|watch| watch.replace(Some(Box::new(progressed))));
    ProgressWatch {
        previous,
        thread: std::marker::PhantomData,
    }
}

/// Ends a [`watch_progress`] watch, restoring the one before it.
pub struct ProgressWatch {
    previous: Option<Box<dyn Fn()>>,
    /// Makes the watch `!Send`, as it must drop on the thread that set it.
    thread: std::marker::PhantomData<*const ()>,
}

impl Drop for ProgressWatch {
    fn drop(&mut self) {
        let previous = self.previous.take();
        PROGRESS.with(|watch| {
            watch.replace(previous);
        });
    }
}

/// Asks `cancelled` each time a provider call on this thread gets further, until the watch drops;
/// a call told so ends with [`ExtensionError::Cancelled`].
pub fn watch_cancel(cancelled: CancelCheck) -> CancelWatch {
    CancelWatch {
        previous: CANCEL.with(|watch| watch.replace(Some(cancelled))),
        thread: std::marker::PhantomData,
    }
}

/// Ends a [`watch_cancel`] watch, restoring the one before it.
pub struct CancelWatch {
    previous: Option<CancelCheck>,
    /// Makes the watch `!Send`, as it must drop on the thread that set it.
    thread: std::marker::PhantomData<*const ()>,
}

impl Drop for CancelWatch {
    fn drop(&mut self) {
        let previous = self.previous.take();
        CANCEL.with(|watch| {
            watch.replace(previous);
        });
    }
}

/// The check of this thread's [`watch_cancel`], for a provider that works on another thread or in
/// another process.
#[must_use]
pub fn cancel_watch() -> Option<CancelCheck> {
    CANCEL.with(|watch| watch.borrow().clone())
}

/// Tells the host that a provider call got further. Call it between the steps of a long call, where
/// the source stays usable when the call ends there.
///
/// # Errors
/// [`ExtensionError::Cancelled`] once the caller no longer wants the result.
pub fn progressed() -> Result<(), ExtensionError> {
    PROGRESS.with(|watch| {
        if let Some(progressed) = watch.borrow().as_ref() {
            progressed();
        }
    });
    if cancel_watch().is_some_and(|cancelled| cancelled()) {
        return Err(ExtensionError::Cancelled);
    }
    Ok(())
}
