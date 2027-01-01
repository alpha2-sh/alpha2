/// The least memory limit a worker works with, in bytes.
pub const LEAST_MEMORY_LIMIT: u64 = 64 << 20;
/// The most [`default_memory_limit`] gives, in bytes.
pub const MOST_DEFAULT_MEMORY_LIMIT: u64 = 2 << 30;

/// Half the memory this process may use, within [`LEAST_MEMORY_LIMIT`] and
/// [`MOST_DEFAULT_MEMORY_LIMIT`].
#[must_use]
pub fn default_memory_limit() -> u64 {
    alpha2_os::memory_capacity()
        .effective_limit()
        .map_or(u64::MAX, |bytes| bytes / 2)
        .clamp(LEAST_MEMORY_LIMIT, MOST_DEFAULT_MEMORY_LIMIT)
}
