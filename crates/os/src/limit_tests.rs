use std::process::{Command, ExitStatus, Stdio};
use std::sync::PoisonError;

use super::*;

#[global_allocator]
static ALLOCATOR: LimitedAllocator = LimitedAllocator;

const MODE: &str = "ALPHA2_OS_TEST_LIMIT";
const MIB: usize = 1 << 20;
const LIMIT_BYTES: u64 = 128 << 20;
const REFUSED: u8 = 7;
const UNEXPECTED: u8 = 9;

fn touched(bytes: usize) -> Vec<u8> {
    let mut block = Vec::<u8>::with_capacity(bytes);
    for page in block.spare_capacity_mut().chunks_mut(4096) {
        page[0].write(1);
    }
    block
}

#[cfg(unix)]
fn map_private(bytes: usize) -> bool {
    // SAFETY: a new private mapping; no existing memory is touched.
    let start = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            bytes,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANON,
            -1,
            0,
        )
    };
    if start == libc::MAP_FAILED {
        return false;
    }
    // SAFETY: the mapping above is `bytes` writable bytes.
    unsafe { start.cast::<u8>().write_bytes(1, bytes) };
    true
}

#[cfg(windows)]
fn map_private(bytes: usize) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc,
    };
    // SAFETY: new pages at an address the system picks; no existing memory is touched.
    let start = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            bytes,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    !start.is_null()
}

#[test]
#[ignore = "run by the tests of this module in a child process"]
fn limited_child() {
    let Some(mode) = std::env::var_os(MODE) else {
        return;
    };
    std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).expect("the end of input");
    let before = touched(64 * MIB);
    limit_own_memory(LIMIT_BYTES).expect("limit");
    let mut held = Vec::new();
    match mode.to_str() {
        Some("large") => held.push(touched(129 * MIB)),
        Some("many") => {
            for _ in 0..4096 {
                held.push(touched(64 << 10));
            }
        }
        Some("growth") => {
            let mut block = touched(MIB);
            for mib in 2..256 {
                block.reserve_exact(mib * MIB);
            }
            held.push(block);
        }
        Some("freed") => {
            drop(before);
            held.push(touched(100 * MIB));
            if live_bytes() > 101 << 20 {
                crate::exit_without_handlers(UNEXPECTED);
            }
        }
        Some("under") => {
            for _ in 0..100 {
                held.push(touched(MIB));
                held.clear();
            }
            held.push(touched(120 * MIB));
            if peak_bytes() < 120 << 20 || live_bytes() < 120 << 20 {
                crate::exit_without_handlers(UNEXPECTED);
            }
        }
        Some("unseen") => {
            let ceiling = usize::try_from(LIMIT_BYTES + UNSEEN_MEMORY_BYTES).expect("bytes");
            for _ in 0..ceiling.div_ceil(16 * MIB) {
                if !map_private(16 * MIB) {
                    crate::exit_without_handlers(REFUSED);
                }
            }
        }
        _ => crate::exit_without_handlers(UNEXPECTED),
    }
    std::hint::black_box(&held);
    crate::exit_without_handlers(0);
}

fn run(mode: &str) -> ExitStatus {
    let _turn = crate::tests::FORK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut child = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "limit::tests::limited_child",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(MODE, mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("child");
    let job =
        crate::KillOnCloseJob::with_memory_limit(LIMIT_BYTES + UNSEEN_MEMORY_BYTES).expect("job");
    job.assign(&child).expect("assign");
    child.wait().expect("wait")
}

#[test]
fn a_process_past_its_memory_limit_exits_with_the_limit_code() {
    for mode in ["large", "many", "growth"] {
        let status = run(mode);
        assert_eq!(
            status.code(),
            Some(i32::from(MEMORY_LIMIT_EXIT)),
            "{mode}: {status}"
        );
    }
}

#[test]
fn memory_freed_from_before_the_limit_does_not_raise_it() {
    let status = run("freed");
    assert!(status.success(), "{status}");
}

#[test]
fn a_process_under_its_limit_runs_on() {
    let status = run("under");
    assert!(status.success(), "{status}");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn memory_the_allocator_does_not_see_ends_at_the_second_wall() {
    assert_eq!(run("unseen").code(), Some(i32::from(REFUSED)));
}
