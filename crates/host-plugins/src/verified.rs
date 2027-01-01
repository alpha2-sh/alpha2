//! Which files hold the bytes of a SHA-256, as far as this process has hashed them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

use alpha2_os::{FileStamp, file_stamp, open_regular};

const MAX_FILES: usize = 1024;

/// A file as it was before it was hashed.
#[derive(Clone, Debug)]
pub struct HashStamp {
    stamp: FileStamp,
    settled: bool,
}

impl HashStamp {
    /// The stamp of the file at `path`, to be taken before its bytes are read; `None` when it
    /// cannot be opened or is not a regular file.
    #[must_use]
    pub fn of(path: &Path) -> Option<Self> {
        Self::at(path, SystemTime::now())
    }

    fn at(path: &Path, now: SystemTime) -> Option<Self> {
        let stamp = file_stamp(&open_regular(path).ok()?).ok()?;
        Some(Self {
            settled: stamp.settled_at(now),
            stamp,
        })
    }
}

/// The files this process hashed and found to match, by path. A file that changed since counts as
/// not hashed, and so does one that was hashed right after a change, once a further change would
/// show.
#[derive(Default)]
pub struct VerifiedFiles(Mutex<HashMap<PathBuf, (HashStamp, String)>>);

impl VerifiedFiles {
    /// The table of this process.
    #[must_use]
    pub fn global() -> &'static Self {
        static FILES: LazyLock<VerifiedFiles> = LazyLock::new(VerifiedFiles::default);
        &FILES
    }

    /// The length of the file at `path` if it was recorded for `sha256` and is unchanged.
    #[must_use]
    pub fn length(&self, path: &Path, sha256: &str) -> Option<u64> {
        self.length_at(path, sha256, SystemTime::now())
    }

    fn length_at(&self, path: &Path, sha256: &str, now: SystemTime) -> Option<u64> {
        let found = HashStamp::at(path, now)?;
        let files = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (hashed, held) = files.get(path)?;
        let unchanged =
            hashed.stamp == found.stamp && (hashed.settled || !found.settled) && held == sha256;
        unchanged.then(|| found.stamp.length())
    }

    /// Records that the file at `path` matched `sha256` when it was hashed after `stamp`.
    pub fn record(&self, path: &Path, sha256: &str, stamp: Option<HashStamp>) {
        let Some(stamp) = stamp else {
            return;
        };
        let mut files = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if files.len() >= MAX_FILES
            && !files.contains_key(path)
            && let Some(other) = files.keys().next().cloned()
        {
            files.remove(&other);
        }
        files.insert(path.to_owned(), (stamp, sha256.to_owned()));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_file_counts_as_hashed_until_it_changes() {
        let path = crate::tests::scratch("verified").join("file");
        std::fs::write(&path, b"one").expect("write");
        let written = SystemTime::now();
        let later = written + Duration::from_secs(60);
        let files = VerifiedFiles::default();
        let hashed = |now| HashStamp::at(&path, now);
        assert_eq!(files.length_at(&path, "a", later), None);

        files.record(&path, "a", hashed(written));
        assert_eq!(files.length_at(&path, "a", written), Some(3));
        assert_eq!(files.length_at(&path, "a", later), None);

        files.record(&path, "a", hashed(later));
        assert_eq!(files.length_at(&path, "a", later), Some(3));
        assert_eq!(files.length_at(&path, "b", later), None);

        std::fs::write(path.with_extension("new"), b"two").expect("write");
        std::fs::rename(path.with_extension("new"), &path).expect("rename");
        assert_eq!(files.length_at(&path, "a", later), None);
    }

    #[test]
    fn the_table_is_bounded() {
        let path = crate::tests::scratch("verified-bound").join("file");
        std::fs::write(&path, b"one").expect("write");
        let stamp = HashStamp::of(&path);
        let files = VerifiedFiles::default();
        for index in 0..MAX_FILES + 5 {
            files.record(&path.with_extension(index.to_string()), "a", stamp.clone());
        }
        assert_eq!(files.0.lock().expect("lock").len(), MAX_FILES);
    }
}
