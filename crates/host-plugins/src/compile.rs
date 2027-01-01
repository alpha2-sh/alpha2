use std::process::Command;

use alpha2_host_worker::{Killed, LiveWorker, WorkerKind};
use alpha2_media::CancelToken;

use super::module_cache::MAX_FILE_BYTES;
use super::process::{cancel_check, crash};
use super::wire::{self, ChildMessage, WireError, host};
use super::{
    CANCELLED, CompileLimits, LogBudget, MAX_LOG_BYTES, PluginError, WorkerCommand, codes,
};

const KIND: WorkerKind = WorkerKind {
    name: "plugin-compile",
    title: "plugin compile worker",
    shutdown: host::SHUTDOWN,
};

const MEMORY_BYTES_PER_THREAD: u64 = 32 << 20;

fn threads_within(memory_bytes: u64, processors: usize) -> usize {
    usize::try_from(memory_bytes / MEMORY_BYTES_PER_THREAD)
        .unwrap_or(usize::MAX)
        .clamp(1, processors)
}

pub(super) fn in_worker(
    command: &WorkerCommand,
    module: &[u8],
    limits: CompileLimits,
    cancel: &CancelToken,
) -> Result<Vec<u8>, PluginError> {
    let failed = |why: String| PluginError::new(codes::LOAD_FAILED, why);
    let mut spawn = Command::new(&command.program);
    spawn
        .args(&command.args)
        .envs(command.envs.iter().map(|(key, value)| (key, value)));
    let processors = std::thread::available_parallelism().map_or(1, usize::from);
    let threads = threads_within(limits.memory_bytes, processors);
    if threads < processors {
        spawn.env("RAYON_NUM_THREADS", threads.to_string());
    }
    let mut log = LogBudget::default();
    let mut worker = LiveWorker::start(
        KIND,
        spawn,
        cancel_check(cancel),
        Some(limits.memory_bytes),
        MAX_LOG_BYTES,
        move |line| log.log(line),
    )
    .map_err(|error| failed(error.to_string()))?;
    #[cfg(test)]
    super::wasm::test_hooks::compiling_in(module, worker.pid());
    worker.arm(limits.deadline);
    let outcome = exchange(&mut worker, module, limits.memory_bytes);
    worker.disarm();
    outcome.unwrap_or_else(|error| Err(ended(&worker, &error, limits)))
}

fn exchange(
    worker: &mut LiveWorker,
    module: &[u8],
    memory_bytes: u64,
) -> Result<Result<Vec<u8>, PluginError>, WireError> {
    worker.read_magic(&wire::MAGIC)?;
    let ChildMessage::Hello(hello) = read(worker)? else {
        return Err(WireError::Malformed(
            "a first frame that is not hello".to_owned(),
        ));
    };
    if let Some(why) = hello.refusal() {
        return Ok(Err(PluginError::new(codes::LOAD_FAILED, why)));
    }
    let expected = worker.next_sequence();
    worker.write(host::COMPILE, &[&memory_bytes.to_le_bytes(), module], None)?;
    let mut machine_code = Vec::new();
    loop {
        match read(worker)? {
            ChildMessage::MachineCode(part) => {
                if (machine_code.len() + part.len()) as u64 > MAX_FILE_BYTES {
                    return Ok(Err(PluginError::new(
                        codes::LIMIT,
                        format!("the plugin's module compiles to more than {MAX_FILE_BYTES} bytes"),
                    )));
                }
                machine_code.extend_from_slice(&part);
            }
            ChildMessage::Compiled { sequence } if sequence == expected => {
                return Ok(Ok(machine_code));
            }
            ChildMessage::CompileFailed { sequence, failure } if sequence == expected => {
                return Ok(Err(PluginError::new(codes::LOAD_FAILED, failure.message)));
            }
            _ => {
                return Err(WireError::Malformed(
                    "another reply to a compile".to_owned(),
                ));
            }
        }
    }
}

fn read(worker: &mut LiveWorker) -> Result<ChildMessage, WireError> {
    worker
        .read(wire::MAX_CHILD_FRAME_BYTES)
        .and_then(wire::parse_child)
}

fn ended(worker: &LiveWorker, error: &WireError, limits: CompileLimits) -> PluginError {
    let past_memory = || {
        PluginError::new(
            codes::LIMIT,
            format!(
                "compiling the plugin's module takes more than {} bytes of memory",
                limits.memory_bytes
            ),
        )
    };
    let broken = || {
        PluginError::new(
            codes::LOAD_FAILED,
            format!("the plugin compile worker broke the wire: {error}"),
        )
    };
    if matches!(error, WireError::Oversized(_) | WireError::Malformed(_)) {
        return broken();
    }
    let status = worker.exit_status();
    match worker.killed() {
        Some(Killed::Cancelled) => PluginError::new(CANCELLED, "the plugin load was cancelled"),
        Some(Killed::Deadline) => PluginError::new(
            codes::LIMIT,
            format!(
                "compiling the plugin's module takes longer than {} ms",
                limits.deadline.as_millis()
            ),
        ),
        Some(Killed::Memory) => past_memory(),
        Some(Killed::Wire) => broken(),
        None if status.is_none() => broken(),
        None if alpha2_host_worker::ended(status).exit
            == Some(i64::from(alpha2_os::MEMORY_LIMIT_EXIT)) =>
        {
            past_memory()
        }
        None => crash("plugin compile worker", codes::LOAD_FAILED, status),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compile_gets_as_many_threads_as_its_memory_feeds() {
        assert_eq!(threads_within(2 << 30, 24), 24);
        assert_eq!(threads_within(1 << 30, 128), 32);
        assert_eq!(threads_within(1 << 20, 24), 1);
    }
}
