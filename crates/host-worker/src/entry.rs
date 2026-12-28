//! The first steps of a worker process.

use std::fs::File;
use std::io::{BufReader, BufWriter};

/// The exit code of a worker whose host is gone or breaks the protocol.
pub const BROKEN_WIRE_EXIT: u8 = 3;

/// The worker's end of its host's pipe.
#[cfg(unix)]
pub type Input = alpha2_os::DescriptorReader;
/// The worker's end of its host's pipe.
#[cfg(not(unix))]
pub type Input = File;

/// What names a shared region in this process.
#[cfg(unix)]
pub type RegionHandle = std::os::fd::OwnedFd;
/// What names a shared region in this process.
#[cfg(not(unix))]
pub type RegionHandle = u64;

/// Prepares this process as a worker: takes standard input and output as the host's pipes, closes
/// what else it inherited, ends with its host or a termination signal, writes no crash dump, and
/// is the out-of-memory killer's first choice. Call it before anything opens a descriptor.
///
/// Exits when the standard streams are missing; `title` names the worker in that diagnostic.
#[must_use]
pub fn enter(title: &str) -> (BufReader<Input>, BufWriter<File>) {
    let (input, output) = match (alpha2_os::claim_stdin(), alpha2_os::claim_stdout()) {
        (Ok(input), Ok(output)) => (input, output),
        (Err(error), _) | (_, Err(error)) => {
            alpha2_os::diagnostic!("{title}: its standard streams: {error}");
            alpha2_os::exit_without_handlers(BROKEN_WIRE_EXIT);
        }
    };
    alpha2_os::close_descriptors_except(&[&input, &output]);
    #[cfg(unix)]
    let input = alpha2_os::DescriptorReader::new(input);
    let _ = alpha2_os::on_termination(|termination| {
        alpha2_os::exit_without_handlers(termination.exit_code());
    });
    let _ = alpha2_os::watch_parent();
    super::program::restore_process_name();
    alpha2_os::disable_crash_dumps();
    alpha2_os::prefer_out_of_memory_kill();
    (BufReader::new(input), BufWriter::new(output))
}

/// The region a frame with [`super::LiveWorker::region_payload`] hands over and its length;
/// `None` when the payload or the descriptor is not one.
#[cfg(unix)]
pub fn take_region(input: &mut BufReader<Input>, payload: &[u8]) -> Option<(RegionHandle, usize)> {
    let len = usize::try_from(u64::from_le_bytes(payload.try_into().ok()?)).ok()?;
    Some((input.get_mut().take_descriptor()?, len))
}

/// The region a frame with [`super::LiveWorker::region_payload`] hands over and its length;
/// `None` when the payload is not one.
#[cfg(not(unix))]
pub fn take_region(_input: &mut BufReader<Input>, payload: &[u8]) -> Option<(RegionHandle, usize)> {
    let (len, handle) = payload.split_first_chunk::<8>()?;
    let handle = u64::from_le_bytes(handle.try_into().ok()?);
    let len = usize::try_from(u64::from_le_bytes(*len)).ok()?;
    Some((handle, len))
}

/// Whether the host sent a descriptor that no frame took.
#[cfg(unix)]
#[must_use]
pub fn descriptors_pending(input: &BufReader<Input>) -> bool {
    input.get_ref().pending() > 0
}

/// Whether the host sent a descriptor that no frame took.
#[cfg(not(unix))]
#[must_use]
pub const fn descriptors_pending(_input: &BufReader<Input>) -> bool {
    false
}
