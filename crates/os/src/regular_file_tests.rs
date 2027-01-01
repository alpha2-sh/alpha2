use std::cell::Cell;
use std::path::PathBuf;
#[cfg(unix)]
use std::time::{Duration, Instant};

use super::*;

const MIB: u64 = 1 << 20;

fn on() -> ControlFlow<()> {
    ControlFlow::Continue(())
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let directory =
            std::env::temp_dir().join(format!("alpha2-os-regular-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("scratch directory");
        Self(directory)
    }

    fn file(&self, bytes: &[u8]) -> PathBuf {
        let path = self.0.join("file");
        std::fs::write(&path, bytes).expect("file");
        path
    }

    fn sparse(&self, length: u64) -> PathBuf {
        let path = self.0.join("sparse");
        File::create(&path)
            .and_then(|file| file.set_len(length))
            .expect("sparse file");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn assert_not_regular(path: &Path) {
    for error in [
        regular_length(path).expect_err("no length"),
        open_regular(path).expect_err("not opened"),
        match read_regular(path, MIB, on) {
            Err(RegularReadError::Io(error)) => error,
            other => panic!("{other:?}"),
        },
    ] {
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        assert_eq!(error.to_string(), "not a regular file");
    }
}

#[test]
fn a_regular_file_is_read_whole() {
    let scratch = Scratch::new("whole");
    let bytes = (0..3 * MIB + 7)
        .map(|at| (at % 251) as u8)
        .collect::<Vec<_>>();
    let path = scratch.file(&bytes);
    let length = bytes.len() as u64;
    assert_eq!(regular_length(&path).expect("length"), length);
    let steps = Cell::new(0);
    let read = read_regular(&path, length, || {
        steps.set(steps.get() + 1);
        on()
    })
    .expect("a file of exactly the limit");
    assert_eq!(read[..], bytes[..]);
    assert!(steps.get() >= 5, "{} steps", steps.get());
    assert!(
        read_regular(&scratch.file(b""), 0, on)
            .expect("empty")
            .is_empty()
    );
}

#[test]
fn a_file_past_the_limit_is_refused_before_it_is_read() {
    let scratch = Scratch::new("limit");
    let path = scratch.sparse(300 * MIB);
    let refused = read_regular(&path, 256 * MIB, || panic!("no byte is read"));
    assert!(
        matches!(refused, Err(RegularReadError::TooLong(length)) if length == 300 * MIB),
        "{refused:?}"
    );
}

#[test]
fn a_step_ends_the_read_after_the_first_chunk() {
    let scratch = Scratch::new("stop");
    let path = scratch.sparse(64 * MIB);
    let steps = Cell::new(0);
    let stopped = read_regular(&path, 64 * MIB, || {
        steps.set(steps.get() + 1);
        if steps.get() > 1 {
            ControlFlow::Break(())
        } else {
            on()
        }
    });
    assert!(
        matches!(stopped, Err(RegularReadError::Stopped)),
        "{stopped:?}"
    );
    assert_eq!(steps.get(), 2);
}

#[test]
fn a_file_that_grows_is_read_up_to_the_limit() {
    let bytes = vec![7; 10_000];
    let whole = read_shared(&bytes[..], 100, 10_000, on).expect("within the limit");
    assert_eq!(whole[..], bytes[..]);
    let past = read_shared(&bytes[..], 100, 9_999, on);
    assert!(
        matches!(past, Err(RegularReadError::TooLong(10_000))),
        "{past:?}"
    );
    let shorter = read_shared(&bytes[..], 20_000, 20_000, on).expect("a file that shrank");
    assert_eq!(shorter[..], bytes[..]);
}

#[test]
fn a_directory_is_no_regular_file() {
    assert_not_regular(&Scratch::new("directory").0);
}

#[test]
fn a_missing_file_is_not_found() {
    let missing = Scratch::new("missing").0.join("none");
    let error = open_regular(&missing).expect_err("no file");
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[cfg(unix)]
#[test]
fn a_device_and_a_pipe_are_refused_at_once() {
    assert_not_regular(Path::new("/dev/zero"));
    let scratch = Scratch::new("pipe");
    let pipe = scratch.0.join("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("mkfifo");
    assert!(made.success());
    let link = scratch.0.join("link");
    std::os::unix::fs::symlink(&pipe, &link).expect("link");
    let started = Instant::now();
    assert_not_regular(&pipe);
    assert_not_regular(&link);
    drop(open_without_waiting(&pipe).expect("a pipe opens without a writer"));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[cfg(windows)]
#[test]
fn a_device_is_refused() {
    assert_not_regular(Path::new(r"\\.\NUL"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_file_under_a_lease_opens_once_the_holder_gives_it_up() {
    use std::os::fd::AsRawFd as _;

    // linux/fcntl.h; the `libc` crate has no name for it.
    const F_SETSIG: libc::c_int = 10;

    let scratch = Scratch::new("lease");
    let path = scratch.file(b"leased");
    let holder = File::options().append(true).open(&path).expect("holder");
    let control = |command, value: libc::c_int| {
        // SAFETY: `fcntl` reads no memory; `holder` is open.
        unsafe { libc::fcntl(holder.as_raw_fd(), command, value) }
    };
    assert_eq!(control(F_SETSIG, libc::SIGURG), 0);
    let started = Instant::now();
    while control(libc::F_SETLEASE, libc::F_WRLCK) != 0 {
        let error = io::Error::last_os_error();
        assert!(started.elapsed() < Duration::from_secs(10), "{error}");
        std::thread::sleep(Duration::from_millis(10));
    }
    let opened = std::thread::scope(|scope| {
        let reader = scope.spawn(|| open_regular(&path).map(|file| file.metadata()));
        std::thread::sleep(Duration::from_millis(200));
        assert!(!reader.is_finished(), "the lease holds the open back");
        std::io::Write::write_all(&mut &holder, b" and written").expect("write");
        assert_eq!(control(libc::F_SETLEASE, libc::F_UNLCK), 0);
        reader.join().expect("reader")
    });
    let length = opened.expect("opened").expect("metadata").len();
    assert_eq!(length, b"leased and written".len() as u64);
}
