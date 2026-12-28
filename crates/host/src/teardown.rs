//! Releasing the GPU host after a command's outcome is out, within a deadline.
//!
//! `wgpu`'s queue drop waits for the queue to go idle (`vkQueueWaitIdle` on Vulkan) with no
//! timeout, so a device that stopped completing work without being reported lost never lets the
//! drop return. `main` therefore reports first and releases here; a release still running after
//! [`configured_gpu_wait_timeout`] is reported and the process exits with the status it would have
//! had, which frees what the device held.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use crate::config::configured_gpu_wait_timeout;
use crate::heartbeat::{self, Joined};
use crate::host::{Host, HostDevice};

/// Ends the process with `code` when the drop takes longer than [`configured_gpu_wait_timeout`].
pub(crate) fn release(host: Option<Host>, code: u8) {
    let Some(host) = host else {
        return;
    };
    release_within(host, configured_gpu_wait_timeout(), code);
}

pub(crate) fn release_replaced(device: HostDevice) -> bool {
    release_on(thread::Builder::new(), device)
}

fn release_on<T: Send + 'static>(thread: thread::Builder, device: T) -> bool {
    let deadline = configured_gpu_wait_timeout();
    let slot = Arc::new(Mutex::new(Some(device)));
    let taken = Arc::clone(&slot);
    let released = thread
        .name("alpha2 teardown".to_owned())
        .spawn(move || drop(take(&taken)));
    let failed = match released {
        Ok(release) => match heartbeat::join_or_leave(release, &[], deadline, Some(deadline)) {
            Joined::Finished(()) => return true,
            Joined::Panicked => "panicked".to_owned(),
            Joined::Left => format!("took longer than {} ms", deadline.as_millis()),
        },
        Err(error) => {
            std::mem::forget(take(&slot));
            format!("got no thread: {error}")
        }
    };
    heartbeat::mark_threads_abandoned();
    alpha2_os::diagnostic!("alpha2-host: releasing the replaced GPU device {failed}; retiring");
    false
}

fn take<T>(slot: &Mutex<Option<T>>) -> Option<T> {
    slot.lock().unwrap_or_else(PoisonError::into_inner).take()
}

fn release_within<T>(value: T, deadline: Duration, code: u8) {
    let (released, watched) = mpsc::channel::<()>();
    let watchdog = thread::Builder::new()
        .name("alpha2 teardown".to_owned())
        .spawn(move || {
            if watched.recv_timeout(deadline) == Err(RecvTimeoutError::Timeout) {
                alpha2_os::diagnostic!(
                    "alpha2-host: releasing the GPU device took longer than {} ms, so the device \
                     may be hung; exiting without waiting for it",
                    deadline.as_millis()
                );
                // The outcome was written and flushed before the release began.
                crate::exit_unflushed(code);
            }
        });
    drop(value);
    drop(released);
    if let Ok(watchdog) = watchdog {
        let _ = watchdog.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_no_thread_can_drop_is_left_and_retires_the_host() {
        struct Device(mpsc::Sender<()>);

        impl Drop for Device {
            fn drop(&mut self) {
                let _ = self.0.send(());
            }
        }

        alpha2_test_support::in_own_process(|| {
            let (dropped, drops) = mpsc::channel();
            assert!(release_on(thread::Builder::new(), Device(dropped.clone())));
            assert!(drops.try_recv().is_ok());
            assert!(!heartbeat::worker_threads_abandoned());

            let no_thread = thread::Builder::new().stack_size(crate::NO_SUCH_STACK_BYTES);
            assert!(!release_on(no_thread, Device(dropped)));
            assert!(drops.try_recv().is_err());
            assert!(heartbeat::worker_threads_abandoned());
        });
    }
}

/// A host drop that never returns, as on a device that never goes idle.
#[cfg(test)]
pub(crate) mod injected {
    use std::sync::atomic::{AtomicBool, Ordering};

    static STALL: AtomicBool = AtomicBool::new(false);

    pub(crate) fn stall_host_drops() {
        STALL.store(true, Ordering::Release);
    }

    pub(crate) struct DropStall;

    impl Drop for DropStall {
        fn drop(&mut self) {
            if STALL.load(Ordering::Acquire) {
                loop {
                    std::thread::park();
                }
            }
        }
    }
}
