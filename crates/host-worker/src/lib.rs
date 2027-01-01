//! The part of a host's worker processes that does not depend on what they do: a child on framed
//! pipes with a deadline and a cancel, its reaping, a pool of idle children, and how the child
//! takes its streams.

mod child;
mod entry;
mod frame;
mod memory;
mod pool;
mod program;
#[cfg(test)]
mod tests;

pub use child::{
    CancelCheck, Ended, HandedRegion, Killed, LiveWorker, SHUTDOWN_GRACE, StartError, WorkerKind,
    ended, spawn_reaper,
};
pub use entry::{BROKEN_WIRE_EXIT, Input, RegionHandle, descriptors_pending, enter, take_region};
pub use frame::{Frame, MAX_PREAMBLE_BYTES, WireError, read_frame, skip_to_magic, write_frame};
pub use memory::{LEAST_MEMORY_LIMIT, MOST_DEFAULT_MEMORY_LIMIT, default_memory_limit};
pub use pool::{IdlePool, Parked};
pub use program::own_program;
