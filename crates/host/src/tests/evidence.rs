use std::cell::Cell;
use std::fs::File;
use std::time::SystemTime;

use super::*;
use crate::evidence::EvidenceStore;

#[derive(Default)]
struct Reads {
    facts: Cell<u32>,
    hashes: Cell<u32>,
}

impl Reads {
    fn counts(&self) -> (u32, u32) {
        (self.facts.get(), self.hashes.get())
    }
}

fn settled() -> SystemTime {
    SystemTime::now() + Duration::from_secs(10)
}

fn facts_of(path: &Path) -> alpha2_native::FileFacts {
    alpha2_native::file_facts(path, false, &CancelToken::default()).expect("facts")
}

fn read_at(
    store: &EvidenceStore,
    path: &Path,
    now: SystemTime,
    hash: bool,
    reads: &Reads,
) -> (u64, Option<String>) {
    let mut read = store.read(path, false, now).expect("a regular file");
    let facts = read
        .facts(|| {
            reads.facts.set(reads.facts.get() + 1);
            Ok::<_, ()>(facts_of(path))
        })
        .expect("facts");
    let sha256 = hash.then(|| {
        read.sha256(|file| {
            reads.hashes.set(reads.hashes.get() + 1);
            crate::assets::sha256(file).map_err(|_| ())
        })
        .expect("hash")
    });
    read.keep();
    (facts.byte_length, sha256)
}

fn sound(directory: &Path, name: &str, level: f32) -> PathBuf {
    let path = directory.join(name);
    write_float_wav(&path, 48_000, &[level; 480]);
    path
}

#[test]
fn an_unchanged_file_is_read_once() {
    let directory = scratch_directory("evidence-once");
    let path = sound(&directory, "a.wav", 0.1);
    let (store, reads) = (EvidenceStore::new(8), Reads::default());
    let first = read_at(&store, &path, settled(), true, &reads);
    let second = read_at(&store, &path, settled(), true, &reads);
    assert_eq!(first, second);
    assert_eq!(reads.counts(), (1, 1));
}

#[test]
fn a_file_changed_in_place_is_read_again() {
    let directory = scratch_directory("evidence-changed");
    let path = sound(&directory, "a.wav", 0.1);
    let (store, reads) = (EvidenceStore::new(8), Reads::default());
    let written = path.metadata().and_then(|found| found.modified());
    let first = read_at(&store, &path, settled(), true, &reads);
    std::thread::sleep(Duration::from_millis(20));
    write_float_wav(&path, 48_000, &[0.2; 480]);
    File::options()
        .write(true)
        .open(&path)
        .and_then(|file| file.set_modified(written.expect("time")))
        .expect("time set back");
    let second = read_at(&store, &path, settled(), true, &reads);
    assert_eq!(first.0, second.0, "equal lengths");
    assert_ne!(first.1, second.1);
    assert_eq!(reads.counts(), (2, 2));
}

#[test]
fn a_file_that_changes_while_it_is_read_is_not_kept() {
    let directory = scratch_directory("evidence-during");
    let path = sound(&directory, "a.wav", 0.1);
    let (store, reads) = (EvidenceStore::new(8), Reads::default());
    let mut read = store.read(&path, false, settled()).expect("read");
    read.facts(|| Ok::<_, ()>(facts_of(&path))).expect("facts");
    std::thread::sleep(Duration::from_millis(20));
    write_float_wav(&path, 48_000, &[0.2; 480]);
    read.keep();
    read_at(&store, &path, settled(), true, &reads);
    assert_eq!(reads.counts(), (1, 1));
}

#[test]
fn a_file_younger_than_its_time_step_is_not_kept() {
    let directory = scratch_directory("evidence-young");
    let path = sound(&directory, "a.wav", 0.1);
    let (store, reads) = (EvidenceStore::new(8), Reads::default());
    read_at(&store, &path, SystemTime::now(), true, &reads);
    read_at(&store, &path, settled(), true, &reads);
    assert_eq!(reads.counts(), (2, 2));
}

#[cfg(unix)]
#[test]
fn a_link_that_moved_reads_its_new_file() {
    let directory = scratch_directory("evidence-link");
    let first = sound(&directory, "a.wav", 0.1);
    let second = sound(&directory, "b.wav", 0.2);
    let link = directory.join("link.wav");
    let (store, reads) = (EvidenceStore::new(8), Reads::default());
    std::os::unix::fs::symlink(&first, &link).expect("link");
    let before = read_at(&store, &link, settled(), true, &reads);
    std::fs::remove_file(&link).expect("remove");
    std::os::unix::fs::symlink(&second, &link).expect("link");
    let after = read_at(&store, &link, settled(), true, &reads);
    assert_ne!(before.1, after.1);
    assert_eq!(reads.counts(), (2, 2));
}

#[test]
fn a_failed_probe_is_not_kept() {
    let directory = scratch_directory("evidence-failed");
    let path = sound(&directory, "a.wav", 0.1);
    let (store, reads) = (EvidenceStore::new(8), Reads::default());
    let mut read = store.read(&path, false, settled()).expect("read");
    assert_eq!(read.facts(|| Err("damaged")), Err("damaged"));
    read.keep();
    read_at(&store, &path, settled(), false, &reads);
    assert_eq!(reads.counts(), (1, 0));
}

#[test]
fn a_hash_asked_later_is_added_to_the_kept_facts() {
    let directory = scratch_directory("evidence-hash");
    let path = sound(&directory, "a.wav", 0.1);
    let (store, reads) = (EvidenceStore::new(8), Reads::default());
    read_at(&store, &path, settled(), false, &reads);
    let hashed = read_at(&store, &path, settled(), true, &reads);
    read_at(&store, &path, settled(), false, &reads);
    assert_eq!(read_at(&store, &path, settled(), true, &reads), hashed);
    assert_eq!(reads.counts(), (1, 1));
}

#[test]
fn a_still_and_a_moving_picture_of_one_file_are_kept_apart() {
    let directory = scratch_directory("evidence-still");
    let path = sound(&directory, "a.wav", 0.1);
    let (store, reads) = (EvidenceStore::new(8), Reads::default());
    read_at(&store, &path, settled(), false, &reads);
    let mut still = store.read(&path, true, settled()).expect("read");
    let measured = Cell::new(false);
    let facts = still.facts(|| {
        measured.set(true);
        Ok::<_, ()>(facts_of(&path))
    });
    assert!(facts.is_ok() && measured.get());
}

#[test]
fn the_least_recently_used_entry_goes_first() {
    let directory = scratch_directory("evidence-oldest");
    let [first, second, third] =
        ["a.wav", "b.wav", "c.wav"].map(|name| sound(&directory, name, 0.1));
    let (store, reads) = (EvidenceStore::new(2), Reads::default());
    for path in [&first, &second, &first, &third] {
        read_at(&store, path, settled(), false, &reads);
    }
    assert_eq!(reads.counts(), (3, 0));
    read_at(&store, &first, settled(), false, &reads);
    assert_eq!(reads.counts(), (3, 0));
    read_at(&store, &second, settled(), false, &reads);
    assert_eq!(reads.counts(), (4, 0));
}

struct RefusesOnce {
    bytes: Vec<u8>,
    at: u64,
    refused: std::sync::atomic::AtomicBool,
}

impl alpha2_host_media::remote::RangeTransport for RefusesOnce {
    fn get(
        &self,
        request: &alpha2_host_media::remote::RangeRequest,
    ) -> Result<alpha2_host_media::remote::RangeResponse, alpha2_host_media::remote::TransportFailure>
    {
        use alpha2_host_media::remote::{RangeResponse, ResponseHeaders};
        let total = self.bytes.len() as u64;
        let last = request.last.min(total - 1);
        let refuse = (request.first..=last).contains(&self.at)
            && !self
                .refused
                .swap(true, std::sync::atomic::Ordering::Relaxed);
        let range = usize::try_from(request.first).expect("offset")
            ..=usize::try_from(last).expect("offset");
        Ok(RangeResponse {
            status: if refuse { 403 } else { 206 },
            headers: ResponseHeaders {
                content_range: Some(format!("bytes {}-{last}/{total}", request.first)),
                etag: Some("\"v1\"".into()),
                ..ResponseHeaders::default()
            },
            body: Box::new(std::io::Cursor::new(self.bytes[range].to_vec())),
        })
    }
}

#[test]
fn a_read_that_fails_once_gives_an_error_and_then_the_whole_file() {
    use alpha2_host_media::remote::{DEFAULT_CACHE_BYTES, RangeTransport, RemoteSession};
    let directory = scratch_directory("evidence-read-error");
    for name in [
        "h264-bt709-copy.ts",
        "audio-adts.aac",
        "audio-mp3-mpeg2-id3v1.mp3",
    ] {
        let part = std::fs::read(corpus(name)).expect("a corpus file");
        let bytes = part.repeat((3 << 20) / part.len());
        let path = directory.join(name);
        std::fs::write(&path, &bytes).expect("write");
        let right = facts_of(&path);
        assert!(right.end.is_some(), "{name}");
        let store = EvidenceStore::new(8);
        let transport = Arc::new(RefusesOnce {
            at: bytes.len() as u64 - 1,
            bytes,
            refused: std::sync::atomic::AtomicBool::new(false),
        });
        let request = || {
            let session = RemoteSession::new(
                Arc::clone(&transport) as Arc<dyn RangeTransport>,
                CancelToken::default(),
                DEFAULT_CACHE_BYTES,
            );
            let object = session.open("https://media.example/take").expect("opens");
            let mut read = store.read(&path, false, settled()).expect("read");
            let facts = read.facts(|| {
                let source = alpha2_host_media::remote::SourceLocation::Remote(object);
                alpha2_native::file_facts(source, false, &CancelToken::default())
            });
            read.keep();
            facts
        };
        let refused = request();
        assert!(
            matches!(refused, Err(alpha2_media::DecodeError::Source(_))),
            "{name}: {refused:?}"
        );
        assert_eq!(*request().expect("facts"), right, "{name}");
        let mut kept = store.read(&path, false, settled()).expect("read");
        assert_eq!(
            *kept.facts(|| Err("measured again")).expect("kept"),
            right,
            "{name}"
        );
    }
}
