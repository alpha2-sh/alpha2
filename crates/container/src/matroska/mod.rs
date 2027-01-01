//! Matroska and `WebM`.

mod block;
mod describe;
mod ebml;
mod lost;
mod read;
mod timing;
mod write;

pub use describe::audio_packet_seconds;
pub use lost::{blocks_lost_between, whole_blocks_lost_after};
pub use read::MatroskaReader;
pub use write::{MatroskaFlavor, MatroskaWriter};

#[cfg(test)]
mod tests;
