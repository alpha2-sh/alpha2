//! Paths every suite shares: the repository's test files and per-test scratch directories.

use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The repository's `tests/`, or `ALPHA2_TESTS_DIR` where a device runs the tests from a copy.
#[must_use]
pub fn tests_dir() -> PathBuf {
    std::env::var_os("ALPHA2_TESTS_DIR").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join(".."),
        PathBuf::from,
    )
}

/// A file of `tests/corpus`.
#[must_use]
pub fn corpus(name: &str) -> PathBuf {
    tests_dir().join("corpus").join(name)
}

/// An empty directory `alpha2-<name>-<pid>-<count>`, new for each call, under the system temporary
/// directory, removed on drop so that a failed assertion does not leave it behind.
///
/// A panicked run keeps its directory and a later process can reuse the pid, so a leftover is
/// removed first.
///
/// # Panics
/// When the directory cannot be made.
#[must_use]
pub fn scratch_dir(name: &str) -> ScratchDir {
    static MADE: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "alpha2-{name}-{}-{}",
        std::process::id(),
        MADE.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .expect("scratch directory");
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(&path).expect("scratch directory");
    }
    ScratchDir(path)
}

/// A directory from [`scratch_dir`].
#[derive(Debug)]
pub struct ScratchDir(PathBuf);

impl std::ops::Deref for ScratchDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for ScratchDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A file in memory whose first read over the byte at `at` fails; every other read works.
pub struct FailsOnce {
    file: Cursor<Vec<u8>>,
    at: u64,
    failed: Arc<AtomicBool>,
}

impl FailsOnce {
    /// The file, and whether its read has failed yet.
    #[must_use]
    pub fn at(at: u64, file: Vec<u8>) -> (Self, Arc<AtomicBool>) {
        let failed = Arc::new(AtomicBool::new(false));
        let source = Self {
            file: Cursor::new(file),
            at,
            failed: Arc::clone(&failed),
        };
        (source, failed)
    }
}

impl Read for FailsOnce {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let from = self.file.position();
        if (from..from + buffer.len() as u64).contains(&self.at)
            && !self.failed.swap(true, Ordering::Relaxed)
        {
            return Err(std::io::Error::other("a bad sector"));
        }
        self.file.read(buffer)
    }
}

impl Seek for FailsOnce {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scratch_directory_is_new_for_each_call_and_goes_on_drop() {
        let first = scratch_dir("test-support-scratch");
        std::fs::write(first.join("left"), "").expect("file");
        let second = scratch_dir("test-support-scratch");
        assert_ne!(*first, *second);
        assert_eq!(std::fs::read_dir(&*second).expect("listing").count(), 0);
        let path = first.to_path_buf();
        drop(first);
        assert!(!path.exists());
        assert!(second.exists());
    }

    #[test]
    fn the_corpus_is_the_repositorys() {
        assert!(corpus("h264-long-gop.mp4").is_file());
    }
}
