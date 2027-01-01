//! Files written beside their final name and moved there once they are whole.

use std::fs::{File, OpenOptions};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const SUFFIX: &str = ".partial";
const NAMES_TRIED: usize = 8;

/// The name of the file at `path` when it starts with a SHA-256 in lowercase hex, whole or before a
/// dot, as the name of every file a plugin cache makes does.
#[must_use]
pub fn own_name(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let (hash, rest) = name.split_at_checked(64)?;
    let hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte);
    (hash.bytes().all(hex) && (rest.is_empty() || rest.starts_with('.'))).then_some(name)
}

/// A new file under a name no other process uses, removed on drop unless it was published.
#[derive(Debug)]
pub struct PartialFile {
    path: PathBuf,
    file: Option<File>,
    published: bool,
}

impl PartialFile {
    /// Creates `<stem>.<random>.partial` in `directory`.
    ///
    /// # Errors
    /// When the file cannot be created.
    pub fn create(directory: &Path, stem: &str) -> io::Result<Self> {
        Self::create_named(directory, stem, || {
            RandomState::new().build_hasher().finish()
        })
    }

    pub(crate) fn create_named(
        directory: &Path,
        stem: &str,
        mut random: impl FnMut() -> u64,
    ) -> io::Result<Self> {
        let mut tried = 0;
        loop {
            let path = directory.join(format!("{stem}.{:016x}{SUFFIX}", random()));
            tried += 1;
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                        published: false,
                    });
                }
                Err(error)
                    if error.kind() == io::ErrorKind::AlreadyExists && tried < NAMES_TRIED => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// Where the file is until it is published.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends `bytes`.
    ///
    /// # Errors
    /// When they cannot be written, or the file was [closed](Self::close).
    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        let file = self.file.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        io::Write::write_all(file, bytes)
    }

    /// Syncs the file and closes it, so that another program can change it at [`Self::path`].
    ///
    /// # Errors
    /// When it cannot be synced.
    pub fn close(&mut self) -> io::Result<()> {
        self.file.take().map_or(Ok(()), |file| file.sync_all())
    }

    /// Closes the file and moves it to `target`, over what is there.
    ///
    /// # Errors
    /// When it cannot be synced or moved; it is removed then.
    pub fn publish(mut self, target: &Path) -> io::Result<()> {
        self.close()?;
        std::fs::rename(&self.path, target)?;
        self.published = true;
        Ok(())
    }

    /// Removes the partial files of a plugin cache's `directory` ([`own_name`]) last written `age` or
    /// longer before `now`.
    pub fn sweep(directory: &Path, age: Duration, now: SystemTime) {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let left_over = own_name(&entry.path()).is_some_and(|name| name.ends_with(SUFFIX))
                && entry
                    .metadata()
                    .ok()
                    .filter(std::fs::Metadata::is_file)
                    .and_then(|metadata| metadata.modified().ok())
                    .and_then(|modified| now.duration_since(modified).ok())
                    .is_some_and(|since| since >= age);
            if left_over {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

impl Drop for PartialFile {
    fn drop(&mut self) {
        self.file.take();
        if !self.published {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_that_start_with_a_whole_hash_are_the_caches() {
        let hash = "0a".repeat(32);
        for own in ["", ".wasm", ".e.cwasm", ".so.signed-sha256", ".1.partial"] {
            let name = hash.clone() + own;
            assert_eq!(own_name(Path::new(&name)), Some(name.as_str()));
        }
        for foreign in [
            "work.partial".to_owned(),
            hash[1..].to_owned(),
            hash.clone() + "0",
            hash.clone() + "-notes.txt",
            hash.to_uppercase(),
            "a".to_owned() + &"\u{e9}".repeat(32),
        ] {
            assert_eq!(own_name(Path::new(&foreign)), None, "{foreign}");
        }
    }

    #[test]
    fn a_taken_name_is_left_alone_and_another_one_tried() {
        let directory = crate::tests::scratch("partial-names");
        let theirs = directory.join("a.0000000000000001.partial");
        std::fs::write(&theirs, b"theirs").expect("write");
        let mut names = [1, 1, 2].into_iter();
        let mut ours = PartialFile::create_named(&directory, "a", || names.next().expect("a name"))
            .expect("the third name is free");
        ours.write_all(b"ours").expect("write");
        assert!(ours.path().ends_with("a.0000000000000002.partial"));
        ours.publish(&directory.join("a")).expect("publish");
        assert_eq!(std::fs::read(directory.join("a")).expect("read"), b"ours");
        assert_eq!(std::fs::read(&theirs).expect("read"), b"theirs");
        let refused = PartialFile::create_named(&directory, "a", || 1).expect_err("always taken");
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&theirs).expect("read"), b"theirs");
    }

    #[test]
    fn a_file_that_is_not_published_is_removed() {
        let directory = crate::tests::scratch("partial-drop");
        let partial = PartialFile::create(&directory, "a").expect("create");
        let path = partial.path().to_owned();
        assert!(path.exists());
        drop(partial);
        assert!(!path.exists());
    }
}
