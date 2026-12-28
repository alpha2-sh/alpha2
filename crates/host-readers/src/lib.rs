//! Reads documents and fonts for a native host in processes of their own.
//!
//! A host starts its own file as a reader with a hidden subcommand that calls [`main`], and opens
//! sources through a [`ReaderClient`]. A file that crashes its reader, takes more memory than the
//! limit or runs past the time of one call ends that reader and fails its request
//! ([`alpha2_extensions::ExtensionError::Reader`]); the host goes on. A reader has the rights of
//! its host: it is no sandbox.

mod client;
mod failure;
#[cfg(feature = "fault-files")]
mod faults;
mod pool;
#[cfg(feature = "wire-fuzz")]
pub mod protocol;
#[cfg(not(feature = "wire-fuzz"))]
mod protocol;
mod reader;
mod source;
#[cfg(test)]
mod tests;

pub use client::{ReaderClient, ReaderCommand, ReaderPolicy};
pub use protocol::{FontRefusal, READER_WIRE_VERSION};
pub use reader::main;
