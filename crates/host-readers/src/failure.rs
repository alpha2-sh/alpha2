use std::time::Duration;

use alpha2_extensions::{ExtensionError, ReaderEnd};
use alpha2_host_worker::{Killed, LiveWorker, WireError, ended};

/// The signal of the Linux kernel's out-of-memory killer, which no reader sends itself.
const SIGKILL: i32 = 9;

fn reader(end: ReaderEnd, message: String) -> ExtensionError {
    ExtensionError::Reader { end, message }
}

pub(crate) fn not_started(why: &str) -> ExtensionError {
    reader(
        ReaderEnd::NotStarted,
        format!("the process that reads it did not start: {why}"),
    )
}

pub(crate) fn end_of(
    live: &LiveWorker,
    error: &WireError,
    memory_limit: u64,
    call_limit: Duration,
) -> ExtensionError {
    if matches!(error, WireError::Malformed(_) | WireError::Oversized(_)) {
        live.kill(Killed::Wire);
    }
    let memory = |why: &str| {
        reader(
            ReaderEnd::MemoryLimit {
                limit_bytes: memory_limit,
            },
            format!("the process that reads it {why}"),
        )
    };
    let limit = format!(
        "needed more memory than its limit of {} MiB",
        memory_limit >> 20
    );
    let crashed = |signal, exit, why: &str| {
        reader(
            ReaderEnd::Crashed { signal, exit },
            format!("the process that reads it {why}"),
        )
    };
    let status = match live.killed() {
        Some(Killed::Cancelled) => return ExtensionError::Cancelled,
        Some(Killed::Deadline) => {
            let limit_ms = u64::try_from(call_limit.as_millis()).unwrap_or(u64::MAX);
            return reader(
                ReaderEnd::TimeLimit { limit_ms },
                format!("the process that reads it took longer than its limit of {limit_ms} ms"),
            );
        }
        Some(Killed::Memory) => return memory(&limit),
        Some(Killed::Wire) => {
            return crashed(None, None, &format!("broke the protocol: {error}"));
        }
        None => ended(live.exit_status()),
    };
    match (status.signal, status.exit) {
        (Some(SIGKILL), _) => memory("was killed, as the system ran out of memory"),
        (Some(signal), _) => crashed(Some(signal), None, &format!("crashed (signal {signal})")),
        (None, Some(exit)) if exit == i64::from(alpha2_os::MEMORY_LIMIT_EXIT) => memory(&limit),
        (None, Some(exit)) if cfg!(windows) => crashed(
            None,
            Some(exit),
            &format!("ended without an answer (exit code {exit:#010x})"),
        ),
        (None, Some(exit)) => crashed(
            None,
            Some(exit),
            &format!("ended without an answer (exit code {exit})"),
        ),
        (None, None) => crashed(None, None, "ended without an answer"),
    }
}
