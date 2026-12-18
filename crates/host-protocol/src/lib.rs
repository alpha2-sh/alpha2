//! Wire framing and protocol request parsing shared by native alpha2 hosts.

pub mod host_frames;
#[cfg(feature = "requests")]
pub mod requests;
pub mod still_entries;
