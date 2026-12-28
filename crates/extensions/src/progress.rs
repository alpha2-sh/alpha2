//! What a host watches a long provider call for: progress, so a watchdog can tell slow from stuck,
//! a wait that ends by its own limit, and a cancel, so the call ends before its result is ready.
//!
//! The watches are thread-local, so a provider needs no handle to them.

use std::any::Any;
use std::cell::RefCell;
use std::sync::Arc;

use crate::ExtensionError;

/// Answers whether the caller of a provider no longer wants its result.
pub type CancelCheck = Arc<dyn Fn() -> bool + Send + Sync>;

type StartWait = Box<dyn Fn() -> Box<dyn Any>>;

thread_local! {
    static PROGRESS: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    static BOUNDED: RefCell<Option<StartWait>> = const { RefCell::new(None) };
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

/// Calls `waiting` each time a provider call on this thread starts a wait that ends by its own limit
/// ([`bounded_wait`]), until the watch drops, and holds what it returns while the wait lasts.
pub fn watch_bounded_waits<G: 'static>(waiting: impl Fn() -> G + 'static) -> BoundedWaitWatch {
    let waiting = move || Box::new(waiting()) as Box<dyn Any>;
    BoundedWaitWatch {
        previous: BOUNDED.with(|watch| watch.replace(Some(Box::new(waiting)))),
        thread: std::marker::PhantomData,
    }
}

/// Ends a [`watch_bounded_waits`] watch, restoring the one before it.
pub struct BoundedWaitWatch {
    previous: Option<StartWait>,
    thread: std::marker::PhantomData<*const ()>,
}

impl Drop for BoundedWaitWatch {
    fn drop(&mut self) {
        let previous = self.previous.take();
        BOUNDED.with(|watch| {
            watch.replace(previous);
        });
    }
}

/// Lasts while a provider call waits for something that ends by its own limit.
pub struct BoundedWait {
    _held: Option<Box<dyn Any>>,
}

/// Tells the host that the calling thread waits, until the result drops, for something that ends by
/// its own limit, so that a watchdog need not count the time.
#[must_use]
pub fn bounded_wait() -> BoundedWait {
    BoundedWait {
        _held: BOUNDED.with(|watch| watch.borrow().as_ref().map(|waiting| waiting())),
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
