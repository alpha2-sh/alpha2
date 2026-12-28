//! The program a host starts its workers from: its own.

use std::io;
use std::path::PathBuf;
use std::process::Command;

#[cfg(any(target_os = "linux", target_os = "android"))]
const RUNNING_FILE: &str = "/proc/self/exe";

/// The program of this process. On Linux it is the file that runs, also after another file took
/// its path or it was removed; elsewhere it is the path this process was started from.
///
/// # Errors
/// When the operating system does not tell the path.
pub fn own_program() -> io::Result<PathBuf> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        Ok(PathBuf::from(RUNNING_FILE))
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        std::env::current_exe()
    }
}

pub(crate) fn name_as_own(command: &mut Command) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if command.get_program() == RUNNING_FILE
        && let Some(name) = std::env::args_os().next()
    {
        use std::os::unix::process::CommandExt;
        command.arg0(name);
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = command;
}

/// Linux names a process after the last part of the file it runs, `exe` for [`own_program`].
pub(crate) fn restore_process_name() {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if let Some(name) = std::env::args_os().next()
        && let Some(name) = std::path::Path::new(&name).file_name()
    {
        let _ = std::fs::write("/proc/self/comm", name.as_encoded_bytes());
    }
}
