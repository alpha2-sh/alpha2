//! A memory limit a process puts on itself.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

/// The exit code of a process that reached the limit of [`limit_own_memory`].
pub const MEMORY_LIMIT_EXIT: u8 = 4;

/// What the operating system lets a process take past its limit before it refuses, for the memory
/// [`LimitedAllocator`] does not see: stacks, allocator overhead and what C libraries map.
pub const UNSEEN_MEMORY_BYTES: u64 = 256 << 20;

static ARMED: AtomicBool = AtomicBool::new(false);
static LIMIT: AtomicI64 = AtomicI64::new(i64::MAX);
static LIVE: AtomicI64 = AtomicI64::new(0);
static PEAK: AtomicI64 = AtomicI64::new(0);

/// The system allocator with the limit of [`limit_own_memory`]; make it the global allocator of a
/// program that starts workers from its own file. Until the limit is set it only looks at one flag.
///
/// An allocation that would pass the limit, or that the system refuses while a limit is set, ends
/// the process with [`MEMORY_LIMIT_EXIT`].
#[derive(Clone, Copy, Debug, Default)]
pub struct LimitedAllocator;

fn signed(bytes: usize) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX)
}

fn charge(bytes: usize) {
    let bytes = signed(bytes);
    let live = LIVE
        .fetch_add(bytes, Ordering::Relaxed)
        .saturating_add(bytes);
    if live > LIMIT.load(Ordering::Relaxed) {
        end();
    }
    if live > PEAK.load(Ordering::Relaxed) {
        PEAK.fetch_max(live, Ordering::Relaxed);
    }
}

fn discharge(bytes: usize) {
    LIVE.fetch_sub(signed(bytes), Ordering::Relaxed);
}

fn made(pointer: *mut u8) -> *mut u8 {
    if pointer.is_null() {
        end();
    }
    pointer
}

#[cold]
fn end() -> ! {
    crate::exit_without_handlers(MEMORY_LIMIT_EXIT)
}

// SAFETY: every call goes to `System` with its arguments unchanged; the counters allocate nothing.
unsafe impl GlobalAlloc for LimitedAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if !ARMED.load(Ordering::Relaxed) {
            // SAFETY: the caller keeps the contract of `alloc`.
            return unsafe { System.alloc(layout) };
        }
        charge(layout.size());
        // SAFETY: as above.
        made(unsafe { System.alloc(layout) })
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if !ARMED.load(Ordering::Relaxed) {
            // SAFETY: the caller keeps the contract of `alloc_zeroed`.
            return unsafe { System.alloc_zeroed(layout) };
        }
        charge(layout.size());
        // SAFETY: as above.
        made(unsafe { System.alloc_zeroed(layout) })
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        if ARMED.load(Ordering::Relaxed) {
            discharge(layout.size());
        }
        // SAFETY: the caller keeps the contract of `dealloc`; `System` made the block.
        unsafe { System.dealloc(pointer, layout) };
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if !ARMED.load(Ordering::Relaxed) {
            // SAFETY: the caller keeps the contract of `realloc`; `System` made the block.
            return unsafe { System.realloc(pointer, layout, size) };
        }
        if let Some(grown) = size.checked_sub(layout.size()) {
            charge(grown);
        } else {
            discharge(layout.size() - size);
        }
        // SAFETY: as above.
        made(unsafe { System.realloc(pointer, layout, size) })
    }
}

/// Limits the memory of this process to about `bytes` more than it holds now, for good.
///
/// - What the global allocator gives out stops at exactly `bytes` when it is a
///   [`LimitedAllocator`].
/// - On Linux the kernel refuses private writable memory past `bytes` and
///   [`UNSEEN_MEMORY_BYTES`], whoever asks for it.
///
/// On Windows and macOS the parent sets the second bound: [`crate::KillOnCloseJob`] and
/// [`crate::child_footprint`].
///
/// # Errors
/// When the kernel refuses the limit (Linux); the allocator's limit holds even then.
pub fn limit_own_memory(bytes: u64) -> io::Result<()> {
    LIVE.store(0, Ordering::Relaxed);
    PEAK.store(0, Ordering::Relaxed);
    LIMIT.store(i64::try_from(bytes).unwrap_or(i64::MAX), Ordering::Relaxed);
    ARMED.store(true, Ordering::Relaxed);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let ceiling = libc::rlim_t::try_from(bytes.saturating_add(UNSEEN_MEMORY_BYTES))
            .map_err(io::Error::other)?;
        let limit = libc::rlimit {
            rlim_cur: ceiling,
            rlim_max: ceiling,
        };
        // SAFETY: `limit` is a valid `rlimit` read by the call; lowering a limit needs no rights.
        if unsafe { libc::setrlimit(libc::RLIMIT_DATA, &raw const limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// What the global allocator has given out and not got back since [`limit_own_memory`]; 0 when
/// more was freed than taken, or without a limit.
#[must_use]
pub fn live_bytes() -> u64 {
    u64::try_from(LIVE.load(Ordering::Relaxed)).unwrap_or(0)
}

/// The highest [`live_bytes`] so far.
#[must_use]
pub fn peak_bytes() -> u64 {
    u64::try_from(PEAK.load(Ordering::Relaxed)).unwrap_or(0)
}

#[cfg(test)]
#[path = "limit_tests.rs"]
mod tests;
