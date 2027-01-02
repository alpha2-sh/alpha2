//! Compiled wasm modules kept on disk between processes.
//!
//! A file is machine code, so the directory must be writable by this user alone. A file holds a
//! tag, the SHA-256 of the rest, and what [`Module::serialize`] gave.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, Once, PoisonError};
use std::time::{Duration, SystemTime};

use sha2::{Digest, Sha256};
use wasmtime::{Engine, Module};

use super::PartialFile;

const TAG: &[u8; 16] = b"alpha2-cwasm-1\0\0";
const DIGEST_BYTES: usize = 32;
pub(super) const MAX_FILE_BYTES: u64 = 1 << 30;
const LAST_USE_STEP: Duration = Duration::from_mins(30);

static STORES: Mutex<usize> = Mutex::new(0);
static STORE_ENDED: Condvar = Condvar::new();

/// A module that is being written to the cache.
#[must_use]
pub(super) struct Storing;

impl Storing {
    pub(super) fn begin() -> Self {
        *STORES.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Self
    }
}

impl Drop for Storing {
    fn drop(&mut self) {
        *STORES.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        STORE_ENDED.notify_all();
    }
}

/// Waits until the modules compiled so far are in the cache, for `limit` at most. A process that
/// exits without it leaves a partial file, and the next one compiles again.
pub fn finish_storing_modules(limit: Duration) {
    let stores = STORES.lock().unwrap_or_else(PoisonError::into_inner);
    drop(STORE_ENDED.wait_timeout_while(stores, limit, |stores| *stores > 0));
}

pub(super) struct ModuleFile {
    directory: PathBuf,
    name: String,
}

struct HexHasher(Sha256);

impl std::hash::Hasher for HexHasher {
    fn finish(&self) -> u64 {
        0
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
}

impl ModuleFile {
    pub(super) fn new(directory: &Path, engine: &Engine, sha256: &str) -> Self {
        use std::hash::Hash;
        let mut hasher = HexHasher(Sha256::new());
        engine.precompile_compatibility_hash().hash(&mut hasher);
        let engine = super::hex(&hasher.0.finalize());
        Self {
            directory: directory.to_owned(),
            name: format!("{sha256}.{engine}.cwasm"),
        }
    }

    pub(super) fn path(&self) -> PathBuf {
        self.directory.join(&self.name)
    }

    fn private_directory(&self) -> bool {
        alpha2_os::create_private_directory(&self.directory)
            .map_err(|error| skipped(&self.directory, &error.to_string()))
            .is_ok()
    }

    pub(super) fn load(&self, engine: &Engine) -> Option<Module> {
        if !self.private_directory() {
            return None;
        }
        let path = self.path();
        let bytes = match read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
            Err(error) => {
                skipped(&path, &error.to_string());
                return None;
            }
        };
        let Some(payload) = checked(&bytes) else {
            skipped(&path, "the file is damaged");
            return None;
        };
        match deserialize(engine, payload) {
            Ok(module) => Some(module),
            Err(error) => {
                skipped(&path, &error.to_string());
                None
            }
        }
    }

    pub(super) fn store(&self, module: &Module) {
        let payload = match module.serialize() {
            Ok(payload) => payload,
            Err(error) => return skipped(&self.path(), &error.to_string()),
        };
        self.store_machine_code(&payload);
    }

    pub(super) fn store_machine_code(&self, payload: &[u8]) {
        if payload.len() as u64 + (TAG.len() + DIGEST_BYTES) as u64 > MAX_FILE_BYTES
            || !self.private_directory()
        {
            return;
        }
        let written = PartialFile::create(&self.directory, &self.name).and_then(|mut partial| {
            partial.write_all(TAG)?;
            partial.write_all(&Sha256::digest(payload))?;
            partial.write_all(payload)?;
            partial.publish(&self.path())
        });
        if let Err(error) = written {
            skipped(&self.path(), &error.to_string());
        }
    }
}

fn read(path: &Path) -> std::io::Result<Vec<u8>> {
    let file = alpha2_os::open_regular(path)?;
    let metadata = file.metadata()?;
    if metadata.len() > MAX_FILE_BYTES {
        return Err(std::io::Error::other("not a compiled module"));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0));
    (&file).take(MAX_FILE_BYTES).read_to_end(&mut bytes)?;
    let now = SystemTime::now();
    let stale = metadata
        .modified()
        .ok()
        .and_then(|used| now.duration_since(used).ok())
        .is_some_and(|since| since > LAST_USE_STEP);
    if stale && let Ok(file) = File::options().write(true).open(path) {
        let _ = file.set_modified(now);
    }
    Ok(bytes)
}

fn checked(bytes: &[u8]) -> Option<&[u8]> {
    let (digest, payload) = bytes.strip_prefix(TAG)?.split_at_checked(DIGEST_BYTES)?;
    (Sha256::digest(payload).as_slice() == digest).then_some(payload)
}

#[expect(
    unsafe_code,
    reason = "wasmtime runs the bytes as machine code; they come from a directory only this user can write or from this program's own worker"
)]
pub(super) fn deserialize(engine: &Engine, payload: &[u8]) -> wasmtime::Result<Module> {
    // SAFETY: `Module::serialize` or `Engine::precompile_module` made the payload, in a directory
    // only this user can write or in a worker that is this program itself.
    unsafe { Module::deserialize(engine, payload) }
}

fn skipped(path: &Path, why: &str) {
    static TOLD: Once = Once::new();
    TOLD.call_once(|| {
        alpha2_os::diagnostic!(
            "alpha2 compiles plugin modules without the file {}: {}",
            alpha2_os::one_line(&path.display().to_string()),
            alpha2_os::one_line(why)
        );
    });
}
