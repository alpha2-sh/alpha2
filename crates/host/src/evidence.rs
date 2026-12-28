//! What local files hold, kept for the life of the host while a file is unchanged.

use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::SystemTime;

use alpha2_native::FileFacts;
use alpha2_os::{FileStamp, file_stamp};

const MAX_ENTRIES: usize = 4096;

static STORE: LazyLock<EvidenceStore> = LazyLock::new(|| EvidenceStore::new(MAX_ENTRIES));

pub fn store() -> &'static EvidenceStore {
    &STORE
}

pub struct EvidenceStore {
    kept: Mutex<Kept>,
    capacity: usize,
}

#[derive(Default)]
struct Kept {
    entries: HashMap<Key, Entry>,
    uses: u64,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    path: PathBuf,
    still: bool,
}

struct Entry {
    stamp: FileStamp,
    facts: Arc<FileFacts>,
    sha256: Option<String>,
    last_use: u64,
}

impl EvidenceStore {
    pub fn new(capacity: usize) -> Self {
        Self {
            kept: Mutex::default(),
            capacity,
        }
    }

    /// Starts a read of `path` at `now`, with what is kept of it when its stamp is unchanged.
    /// `None` for a path that is not a regular file or cannot be opened and stamped.
    pub fn read(&self, path: &Path, still: bool, now: SystemTime) -> Option<FileRead<'_>> {
        if !path.is_file() {
            return None;
        }
        let file = File::open(path).ok()?;
        let stamp = file_stamp(&file).ok()?;
        let key = Key {
            path: path.to_owned(),
            still,
        };
        let mut kept = self.lock();
        kept.uses += 1;
        let last_use = kept.uses;
        let found = kept
            .entries
            .get_mut(&key)
            .filter(|entry| entry.stamp == stamp)
            .map(|entry| {
                entry.last_use = last_use;
                (Arc::clone(&entry.facts), entry.sha256.clone())
            });
        drop(kept);
        let (facts, sha256) = found.map_or((None, None), |(facts, hash)| (Some(facts), hash));
        Some(FileRead {
            store: self,
            settled: stamp.settled_at(now),
            key,
            file,
            stamp,
            facts,
            sha256,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn insert(&self, key: Key, stamp: FileStamp, facts: Arc<FileFacts>, sha256: Option<String>) {
        let mut kept = self.lock();
        kept.uses += 1;
        let last_use = kept.uses;
        let sha256 = sha256.or_else(|| {
            let entry = kept.entries.get(&key)?;
            (entry.stamp == stamp).then(|| entry.sha256.clone())?
        });
        kept.entries.insert(
            key,
            Entry {
                stamp,
                facts,
                sha256,
                last_use,
            },
        );
        if kept.entries.len() > self.capacity {
            let oldest = kept
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_use)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                kept.entries.remove(&oldest);
            }
        }
    }
}

/// One request's read of a file; what is kept is not read again.
pub struct FileRead<'a> {
    store: &'a EvidenceStore,
    key: Key,
    file: File,
    stamp: FileStamp,
    settled: bool,
    facts: Option<Arc<FileFacts>>,
    sha256: Option<String>,
}

impl FileRead<'_> {
    /// # Errors
    /// What `measure` fails with; nothing is kept of it.
    pub fn facts<E>(
        &mut self,
        measure: impl FnOnce() -> Result<FileFacts, E>,
    ) -> Result<Arc<FileFacts>, E> {
        if let Some(facts) = &self.facts {
            return Ok(Arc::clone(facts));
        }
        let facts = Arc::new(measure()?);
        self.facts = Some(Arc::clone(&facts));
        Ok(facts)
    }

    /// # Errors
    /// What `hash` fails with; nothing is kept of it.
    pub fn sha256<E>(
        &mut self,
        hash: impl FnOnce(&mut File) -> Result<String, E>,
    ) -> Result<String, E> {
        if let Some(sha256) = &self.sha256 {
            return Ok(sha256.clone());
        }
        let sha256 = hash(&mut self.file)?;
        self.sha256 = Some(sha256.clone());
        Ok(sha256)
    }

    /// Keeps what was read, unless the file changed since the read began or so shortly before it
    /// that its times may not show a further change.
    pub fn keep(self) {
        let Some(facts) = self.facts else {
            return;
        };
        let unchanged = File::open(&self.key.path)
            .and_then(|file| file_stamp(&file))
            .is_ok_and(|stamp| stamp == self.stamp);
        if self.settled && unchanged {
            self.store.insert(self.key, self.stamp, facts, self.sha256);
        }
    }
}
