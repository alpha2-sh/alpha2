use std::io::Write as _;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use super::*;

const MAGIC: [u8; 8] = *b"A2TESTW\n";
const READY: u8 = 0x40;
const KIND: WorkerKind = WorkerKind {
    name: "test",
    title: "test worker",
    shutdown: 1,
};
const HELPER: &str = "ALPHA2_TEST_HOST_WORKER_HELPER";
const START_DEADLINE: Duration = Duration::from_secs(60);

fn helper(program: impl AsRef<std::ffi::OsStr>, test: &str) -> Command {
    let mut command = Command::new(program);
    command
        .args([
            "--exact",
            &format!("tests::{test}"),
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HELPER, "1");
    command
}

#[test]
#[ignore = "the worker other tests start"]
fn run_as_ready_worker() {
    if std::env::var_os(HELPER).is_none() {
        return;
    }
    let (mut input, mut output) = enter("test worker");
    output.write_all(&MAGIC).expect("magic");
    let name = std::fs::read("/proc/self/comm").unwrap_or_default();
    write_frame(&mut output, READY, &[&name]).expect("ready");
    let ended = matches!(
        read_frame(&mut input, 0),
        Ok(Frame { tag, .. }) if tag == KIND.shutdown
    );
    alpha2_os::exit_without_handlers(u8::from(!ended));
}

fn start(program: impl AsRef<std::ffi::OsStr>) -> (LiveWorker, Frame) {
    let mut worker = LiveWorker::start(
        KIND,
        helper(program, "run_as_ready_worker"),
        Arc::new(|| false),
        None,
        4096,
        |line| eprintln!("{}", String::from_utf8_lossy(line)),
    )
    .expect("a worker");
    worker.arm(START_DEADLINE);
    worker.read_magic(&MAGIC).expect("magic");
    let ready = worker.read(64).expect("ready");
    worker.disarm();
    (worker, ready)
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "a worker that takes memory without end, which a test starts"]
fn run_as_growing_worker() {
    if std::env::var_os(HELPER).is_none() {
        return;
    }
    let mut held = Vec::new();
    loop {
        held.push(vec![1_u8; 16 << 20]);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn a_worker_past_its_footprint_limit_is_killed() {
    let worker = LiveWorker::start(
        KIND,
        helper(own_program().expect("own program"), "run_as_growing_worker"),
        Arc::new(|| false),
        Some(64 << 20),
        4096,
        |_| {},
    )
    .expect("a worker");
    worker.arm(START_DEADLINE);
    while worker.killed().is_none() {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(worker.killed(), Some(Killed::Memory));
}

#[test]
fn an_idle_pool_gives_a_worker_back_only_for_its_key() {
    let pool = IdlePool::new("test", 1, Duration::from_secs(60));
    let (worker, ready) = start(own_program().expect("own program"));
    assert_eq!(ready.tag, READY);
    let pid = worker.pid();
    pool.put("a", worker);
    assert!(pool.take(&"b").is_none());
    let worker = pool.take(&"a").expect("the parked worker");
    assert_eq!(worker.pid(), pid);
    pool.put("a", worker);
    pool.shutdown();
    assert_eq!(pool.idle_count(), 0);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "a host whose file is removed, which a test starts"]
fn run_as_host_without_a_file() {
    if std::env::var_os(HELPER).is_none() {
        return;
    }
    std::fs::remove_file(std::env::current_exe().expect("own path")).expect("remove");
    let (worker, ready) = start(own_program().expect("own program"));
    assert_eq!(ready.payload, b"replaced-host\n");
    worker.terminate();
}

#[cfg(target_os = "linux")]
#[test]
fn a_worker_starts_after_the_host_file_was_replaced() {
    let own = std::env::current_exe().expect("own path");
    let dir = own.with_file_name(format!("replaced-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("directory");
    let host = dir.join("replaced-host");
    std::fs::hard_link(&own, &host)
        .or_else(|_| std::fs::copy(&own, &host).map(|_| ()))
        .expect("another name for the host");
    let status = helper(&host, "run_as_host_without_a_file")
        .status()
        .expect("the host");
    let removed = !host.exists();
    std::fs::remove_dir_all(&dir).expect("cleanup");
    assert!(removed, "the host still had its file");
    assert!(status.success(), "{status}");
}
