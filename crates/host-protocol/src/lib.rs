//! Wire framing, runtime effect requests, and protocol request parsing shared by native alpha2
//! hosts.

#[cfg(feature = "effect-requests")]
pub mod effect_request;
pub mod host_frames;
#[cfg(feature = "requests")]
pub mod requests;
pub mod still_entries;
