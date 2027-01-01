//! Transactional partial-file staging, advisory locking, and atomic output publishing.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use alpha2_media::{CancelToken, EncodeError};
use alpha2_os::{NameLimit, NameUnit, PublishMethod, Published, RetryPolicy};
use unicode_normalization::UnicodeNormalization;

/// The absolute path, NFC-composed and lower-cased. Windows and macOS file systems usually ignore
/// case, and macOS also normalization; the clients compare by the same rule.
fn output_key(path: &Path) -> String {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    absolute
        .to_string_lossy()
        .nfc()
        .collect::<String>()
        .to_lowercase()
}

/// The prefix of an [`EncodeError::OutputInUse`] message, when a live export writes the partial.
pub const PARTIAL_OUTPUT_IN_USE: &str = "another export is writing this output";

const TAG_PARTIAL: &str = "a2partial";
const TAG_KEPT: &str = "a2kept";
const TAG_PICTURE: &str = "a2picture";
const STAGING_PREFIX: &str = "alpha2-stage-";
const KEPT_STAGING_PREFIX: &str = "alpha2-kept-";
/// The two probe files' tags; the claim renames one to the other.
const TAG_PROBE: [&str; 2] = ["a2probe1", "a2probe2"];
/// The most kept files one output path gets: `a2kept`, then `a2kept2` to `a2kept99`.
const KEPT_NAMES: u32 = 99;

/// How long publishing retries while another program holds the target or partial open without
/// sharing deletion (Windows).
pub const PUBLISH_RETRY_BUDGET: Duration = Duration::from_secs(10);
/// How long the claim's probe rename keeps trying the same way.
const PROBE_RETRY_BUDGET: Duration = Duration::from_secs(2);
/// How long a claim waits for a held lock: on macOS a child between `fork` and `exec` briefly holds
/// a copy of a just-closed lock handle; Windows releases the locks of a terminated process after a
/// delay that depends on system resources (`LockFileEx`).
const CLAIM_IN_USE_WAIT: Duration = if cfg!(windows) {
    Duration::from_secs(2)
} else {
    Duration::from_millis(250)
};
const CLAIM_IN_USE_POLL: Duration = Duration::from_millis(10);
const STAGING_COPY_CHUNK: usize = 4 << 20;
/// Bytes written between two syncs of an output, so the final sync flushes at most this much and
/// a destination that stops answering is found while writing, by the stall limit.
pub const PERIODIC_SYNC_BYTES: u64 = 256 << 20;

fn output_error(error: impl std::fmt::Display) -> EncodeError {
    EncodeError::Output(error.to_string())
}

fn output_error_at(path: &Path, error: impl std::fmt::Display) -> EncodeError {
    EncodeError::Output(format!("{}: {error}", path.display()))
}

/// What an output does with a file already at its path.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ExistingOutput {
    /// Refuse it, before writing and again at the rename (the default).
    #[default]
    Refuse,
    /// Replace a regular file there once the output is whole. Symlinks, devices, FIFOs, sockets
    /// and directories are refused.
    Replace,
}

/// Where an output goes and what it does with a file already there.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputTarget {
    /// The output's final path.
    pub path: PathBuf,
    /// What happens to a file already at `path`.
    pub existing: ExistingOutput,
}

impl OutputTarget {
    /// `path`, replacing a regular file there.
    #[must_use]
    pub fn replacing(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            existing: ExistingOutput::Replace,
        }
    }
}

impl From<PathBuf> for OutputTarget {
    fn from(path: PathBuf) -> Self {
        Self {
            path,
            existing: ExistingOutput::Refuse,
        }
    }
}

impl From<&Path> for OutputTarget {
    fn from(path: &Path) -> Self {
        path.to_owned().into()
    }
}

impl From<&PathBuf> for OutputTarget {
    fn from(path: &PathBuf) -> Self {
        path.clone().into()
    }
}

impl From<String> for OutputTarget {
    fn from(path: String) -> Self {
        PathBuf::from(path).into()
    }
}

impl From<&String> for OutputTarget {
    fn from(path: &String) -> Self {
        PathBuf::from(path).into()
    }
}

impl From<&str> for OutputTarget {
    fn from(path: &str) -> Self {
        PathBuf::from(path).into()
    }
}

impl From<&OutputTarget> for OutputTarget {
    fn from(target: &OutputTarget) -> Self {
        target.clone()
    }
}

/// How a finished output was published.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PublishReport {
    /// How the partial file was moved into place.
    pub method: PublishMethod,
    /// The folder could not seek, so the output was written to a staging file in the temporary
    /// directory and copied in once finished.
    pub staged_locally: bool,
    /// Retries while another program held a file (Windows).
    pub retries: u32,
}

/// Whether a container rewrites earlier bytes (MP4 index, WAV header), which the folder must allow.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SeekNeed {
    /// The writer seeks; a folder that cannot seek gets a staging file.
    Required,
    /// The writer only appends.
    NotNeeded,
}

/// How many times a claim reopens the partial when the file it locked was removed or replaced by
/// the finishing export that held it.
const CLAIM_ATTEMPTS: usize = 8;

fn parent_dir(final_path: &Path) -> &Path {
    final_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// FNV-1a 64-bit: a fixed hash, so sibling names are the same in every process and build.
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The sibling name of `name` carrying `tag` within `limit`: `<stem>.<tag>.<ext>`, unless the
/// longest sibling (`a2partial`) would not fit; then every sibling is
/// `<stem prefix>~<8 hex>.<tag>.<ext>` with the low 32 bits of FNV-1a-64 over `name`.
fn sibling_name(name: &str, stem: &str, extension: &str, tag: &str, limit: NameLimit) -> String {
    let named = |stem: &str, tag: &str| format!("{stem}.{tag}.{extension}");
    if limit.length(&named(stem, TAG_PARTIAL)) <= limit.max {
        return named(stem, tag);
    }
    let hash = format!("~{:08x}", fnv1a_64(name.as_bytes()) & 0xffff_ffff);
    let room = limit
        .max
        .saturating_sub(limit.length(&named(&hash, TAG_PARTIAL)));
    let mut used = 0;
    let mut prefix = 0;
    for (index, character) in stem.char_indices() {
        let units = match limit.unit {
            NameUnit::Bytes => character.len_utf8(),
            NameUnit::Utf16 => character.len_utf16(),
        };
        if used + units > room {
            break;
        }
        used += units;
        prefix = index + character.len_utf8();
    }
    named(&format!("{}{hash}", &stem[..prefix]), tag)
}

/// The sibling of `final_path` carrying `tag` ([`sibling_name`]); `bin`
/// stands for a missing extension.
///
/// # Errors
/// When the file name is not UTF-8.
fn sibling_path(final_path: &Path, tag: &str) -> Result<PathBuf, EncodeError> {
    let name = final_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| EncodeError::Output("output path has no UTF-8 file name".into()))?;
    let extension = final_path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("bin");
    let stem = final_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(name);
    let limit = alpha2_os::name_limit(parent_dir(final_path));
    Ok(final_path.with_file_name(sibling_name(name, stem, extension, tag, limit)))
}

/// `<stem>.a2partial.<ext>` beside `final_path`.
///
/// # Errors
/// When the file name is not UTF-8.
pub fn partial_output_path(final_path: &Path) -> Result<PathBuf, EncodeError> {
    Ok(Siblings::of(final_path)?.partial)
}

/// `<stem>.a2picture.<ext>` beside `final_path`: a finished file of pictures alone, which the
/// output is then put together from.
///
/// # Errors
/// When the file name is not UTF-8.
pub fn picture_output_path(final_path: &Path) -> Result<PathBuf, EncodeError> {
    sibling_path(final_path, TAG_PICTURE)
}

struct Siblings {
    partial: PathBuf,
    probes: [PathBuf; 2],
}

impl Siblings {
    fn of(final_path: &Path) -> Result<Self, EncodeError> {
        Ok(Self {
            partial: sibling_path(final_path, TAG_PARTIAL)?,
            probes: [
                sibling_path(final_path, TAG_PROBE[0])?,
                sibling_path(final_path, TAG_PROBE[1])?,
            ],
        })
    }
}

/// An output and every other name that writing it deletes or replaces.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimedNames {
    output: PathBuf,
    reserved: Vec<PathBuf>,
}

impl ClaimedNames {
    fn iter(&self) -> impl Iterator<Item = &Path> {
        std::iter::once(&self.output)
            .chain(&self.reserved)
            .map(PathBuf::as_path)
    }
}

/// The names a [`PartialOutput`] at `output` takes. A file name that is not UTF-8 has no others,
/// and its claim is refused.
#[must_use]
pub fn claimed_names(output: &Path) -> ClaimedNames {
    ClaimedNames {
        output: output.to_owned(),
        reserved: Siblings::of(output)
            .map(|Siblings { partial, probes }| std::iter::once(partial).chain(probes).collect())
            .unwrap_or_default(),
    }
}

/// [`claimed_names`] of a proxy, which also writes its [`picture_output_path`].
#[must_use]
pub fn proxy_names(output: &Path) -> ClaimedNames {
    let mut names = claimed_names(output);
    if let Ok(pictures) = picture_output_path(output) {
        let ClaimedNames { output, reserved } = claimed_names(&pictures);
        names.reserved.push(output);
        names.reserved.extend(reserved);
    }
    names
}

/// The names taken by the outputs of one request.
#[derive(Debug, Default)]
pub struct TakenNames(HashMap<String, PathBuf>);

/// Two outputs of one request of which one would be written over, or deleted for, the other.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SharedName {
    earlier: PathBuf,
    later: PathBuf,
    name: PathBuf,
}

impl std::fmt::Display for SharedName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = output_key(&self.name);
        write!(
            formatter,
            "{} and {}",
            self.earlier.display(),
            self.later.display()
        )?;
        if key == output_key(&self.earlier) && key == output_key(&self.later) {
            return Ok(());
        }
        write!(
            formatter,
            " ({} is a name an output uses for itself)",
            self.name.display()
        )
    }
}

impl TakenNames {
    /// Adds the names of one output.
    ///
    /// # Errors
    /// When an earlier output has one of them.
    pub fn take(&mut self, names: &ClaimedNames) -> Result<(), SharedName> {
        for name in names.iter() {
            if let Some(earlier) = self.0.insert(output_key(name), names.output.clone()) {
                return Err(SharedName {
                    earlier,
                    later: names.output.clone(),
                    name: name.to_owned(),
                });
            }
        }
        Ok(())
    }
}

/// Why [`refuse_inputs`] refused a request.
#[derive(Debug)]
pub enum InputRefusal {
    /// Writing would replace or delete an input. The message names both.
    Input(String),
    /// A file's identity could not be read.
    Io(std::io::Error),
}

/// Refuses outputs that would replace or delete an input, given as a label and a path. Files are
/// compared by identity, so links are caught; names where no file is are free.
///
/// # Errors
/// The first input in danger, or a file whose identity cannot be read.
pub fn refuse_inputs(
    outputs: &[ClaimedNames],
    inputs: &[(String, &Path)],
) -> Result<(), InputRefusal> {
    for names in outputs {
        for name in names.iter() {
            if fs::symlink_metadata(name).is_err() {
                continue;
            }
            let canonical = fs::canonicalize(name).ok();
            for (label, input) in inputs {
                let same = alpha2_os::same_file_at(name, input).map_err(InputRefusal::Io)?;
                if same || lies_inside(canonical.as_deref(), input) {
                    return Err(InputRefusal::Input(endangered(
                        &names.output,
                        name,
                        label,
                        same,
                    )));
                }
            }
        }
    }
    if outputs.is_empty() {
        return Ok(());
    }
    let temporary = fs::canonicalize(std::env::temp_dir()).ok();
    for (label, input) in inputs {
        if is_staging_file(temporary.as_deref(), input) {
            return Err(InputRefusal::Input(format!(
                "{label} is {}, a name of the staging files that an export deletes from the temporary folder: rename the input",
                input.display()
            )));
        }
    }
    Ok(())
}

fn lies_inside(canonical: Option<&Path>, input: &Path) -> bool {
    input.is_dir()
        && canonical.is_some_and(|name| {
            fs::canonicalize(input).is_ok_and(|folder| name.starts_with(folder))
        })
}

fn endangered(output: &Path, name: &Path, label: &str, same: bool) -> String {
    let relation = if same { "is" } else { "lies inside" };
    if name == output {
        return format!(
            "the output {} {relation} {label}: write it elsewhere",
            output.display()
        );
    }
    format!(
        "writing {} would delete {}, which {relation} {label}: it is a name the output uses for itself; rename the input",
        output.display(),
        name.display()
    )
}

fn is_staging_file(temporary: Option<&Path>, input: &Path) -> bool {
    let staged = |path: &Path| {
        path.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(STAGING_PREFIX))
    };
    let linked = fs::symlink_metadata(input).is_ok_and(|metadata| metadata.is_symlink());
    (linked || staged(input))
        && fs::canonicalize(input).is_ok_and(|file| {
            staged(&file)
                && file
                    .parent()
                    .is_some_and(|folder| Some(folder) == temporary)
        })
}

fn kept_tag(n: u32) -> String {
    if n <= 1 {
        TAG_KEPT.to_owned()
    } else {
        format!("{TAG_KEPT}{n}")
    }
}

static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

/// A process-unique short name in `partial`'s folder, used to rename a partial before removing it.
fn discard_path(partial: &Path) -> PathBuf {
    let n = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
    partial.with_file_name(format!(".a2del-{}-{n}", std::process::id()))
}

fn in_use(partial: &Path) -> EncodeError {
    EncodeError::OutputInUse(format!(
        "{PARTIAL_OUTPUT_IN_USE}: its partial file {} is held by an export still running",
        partial.display()
    ))
}

/// Locks a partial file; `Ok(false)` when another handle holds it.
type Lock<'a> = &'a mut dyn FnMut(&File) -> std::io::Result<bool>;

/// Opens and locks the partial at `path`, and reports whether this call created it; `None` when it
/// does not exist and `create` is false.
///
/// A held lock is retried every 10 ms for 250 ms. A file this call created but could not lock (no
/// working locks) is removed; a pre-existing one is left, as it may be another export's.
///
/// # Errors
/// [`PARTIAL_OUTPUT_IN_USE`] when another handle holds the lock, or the file system's error.
fn lock_partial(
    path: &Path,
    create: bool,
    lock: Lock<'_>,
) -> Result<Option<(File, bool)>, EncodeError> {
    let at = |error: std::io::Error| output_error_at(path, error);
    let started = Instant::now();
    let mut changes = 0;
    while changes < CLAIM_ATTEMPTS {
        let Some((file, created)) = open_partial(path, create).map_err(at)? else {
            if create {
                // Removed between two opens, or an SMB name kept until the removed file's last
                // handle closes: look again.
                changes += 1;
                continue;
            }
            return Ok(None);
        };
        let locked = match lock(&file) {
            Ok(locked) => locked,
            Err(error) => {
                if created && alpha2_os::same_file(&file, path).unwrap_or(false) {
                    let _ = fs::remove_file(path);
                }
                return Err(at(error));
            }
        };
        if !locked {
            if started.elapsed() < CLAIM_IN_USE_WAIT {
                drop(file);
                std::thread::sleep(CLAIM_IN_USE_POLL);
                continue;
            }
            return Err(in_use(path));
        }
        // The holder may have removed or renamed it between the open and the lock.
        if alpha2_os::same_file(&file, path).map_err(at)? {
            return Ok(Some((file, created)));
        }
        changes += 1;
    }
    Err(EncodeError::Output(format!(
        "the partial file {} kept changing while it was claimed",
        path.display()
    )))
}

/// Opens the partial at `path` read-write and reports whether this call created it; `None` when
/// nothing is there or it vanished between create and open.
fn open_partial(path: &Path, create: bool) -> std::io::Result<Option<(File, bool)>> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    if create {
        match options.clone().create_new(true).open(path) {
            Ok(file) => return Ok(Some((file, true))),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    let keep_trying = || true;
    let retry = RetryPolicy {
        budget: PROBE_RETRY_BUDGET,
        on_wait: &keep_trying,
    };
    match alpha2_os::with_publish_retries(&retry, || options.open(path)) {
        Ok((file, _)) => Ok(Some((file, false))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// ` (it had <n> other names)` when the stale partial `file` has other hard links, such as a
/// published output a crash left linked to it.
fn other_names(file: &File) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match file.metadata().map(|metadata| metadata.nlink()) {
            Ok(links) if links > 1 => format!(" (it had {} other names)", links - 1),
            _ => String::new(),
        }
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        String::new()
    }
}

/// Where an output stands, which decides what happens to its partial if it is dropped.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PartialState {
    /// Being written: removed if dropped.
    Writing,
    /// Written and closed but not published: kept if dropped.
    Finished,
    /// Synced, and waits for the other outputs of its request: removed if dropped.
    Settled,
    /// Moved into place.
    Published,
    /// Moved aside after a failed publish, or left in place when even that failed.
    Kept,
    /// Removed.
    Discarded,
}

/// The partial file of one output from claim to publish or removal: its path, its
/// lock, and any staging file.
///
/// Sinks declare it after their writer field so the writer closes first on drop, since Windows
/// cannot rename or remove an open file without delete sharing. Dropped while writing it removes
/// the file; dropped finished but unpublished it keeps it ([`EncodeError::Publish`]).
pub struct PartialOutput {
    target: OutputTarget,
    path: PathBuf,
    lock: Option<File>,
    staging: Option<Staging>,
    state: PartialState,
    /// Bytes handed to the writer since the last periodic sync ([`Self::wrote`]).
    unsynced: u64,
    /// The write path's length at the last sync.
    synced_len: u64,
}

impl PartialOutput {
    /// Claims the partial file of an output at `target`: refuses an existing output (or, replacing,
    /// anything but a regular file), creates and locks the partial (replacing a stale one), then
    /// probes the folder. A folder that cannot seek gets a staging file when `seek` requires it.
    ///
    /// # Errors
    /// For a refused target, a partial a live export holds ([`PARTIAL_OUTPUT_IN_USE`]), a non-UTF-8
    /// file name, a folder that cannot rename without replacing, or a file-system failure.
    pub fn claim(target: &OutputTarget, seek: SeekNeed) -> Result<Self, EncodeError> {
        match target.existing {
            ExistingOutput::Refuse => {
                if fs::symlink_metadata(&target.path).is_ok() {
                    return Err(EncodeError::Output(
                        "refusing to overwrite an existing output file".into(),
                    ));
                }
            }
            ExistingOutput::Replace => {
                replaceable(&target.path).map_err(EncodeError::Output)?;
                #[cfg(windows)]
                warn_if_held(&target.path);
            }
        }
        let mut claimed = Self::claim_partial_locking(target, &mut alpha2_os::try_lock_exclusive)?;
        if !claimed.probe(seek)? && seek == SeekNeed::Required {
            let staging = Staging::create(&target.path)?;
            alpha2_os::diagnostic!(
                "alpha2: {} cannot rewrite a file at an earlier offset; this export is written to {} and copied there when it is finished",
                parent_dir(&target.path).display(),
                staging.path.display()
            );
            claimed.staging = Some(staging);
        }
        Ok(claimed)
    }

    /// Creates and locks `target`'s partial with `lock`, removing a stale one first. Neither
    /// target nor folder is checked.
    fn claim_partial_locking(target: &OutputTarget, lock: Lock<'_>) -> Result<Self, EncodeError> {
        let path = partial_output_path(&target.path)?;
        for _ in 0..CLAIM_ATTEMPTS {
            let (file, created) = lock_partial(&path, true, lock)?
                .ok_or_else(|| EncodeError::Output("the partial file was not created".into()))?;
            if created {
                return Ok(Self {
                    target: target.clone(),
                    path,
                    lock: Some(file),
                    staging: None,
                    state: PartialState::Writing,
                    unsynced: 0,
                    synced_len: 0,
                });
            }
            alpha2_os::diagnostic!(
                "alpha2: replacing {}, a partial file no running export holds{}",
                path.display(),
                other_names(&file)
            );
            // Remove without truncating: a stale partial may be a second name of a published file.
            let keep_trying = || true;
            let retry = RetryPolicy {
                budget: PROBE_RETRY_BUDGET,
                on_wait: &keep_trying,
            };
            match alpha2_os::with_publish_retries(&retry, || fs::remove_file(&path)) {
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(output_error_at(&path, error)),
            }
            drop(file);
        }
        Err(EncodeError::Output(format!(
            "the partial file {} kept changing while it was claimed",
            path.display()
        )))
    }

    /// Probes the folder with two sibling files: whether a file can be rewritten at an earlier
    /// offset (when `seek` asks) and whether a non-replacing rename works, using the publish
    /// ladder. Leftover probe files are this export's to remove, since it holds the lock. Returns
    /// whether the folder can seek.
    ///
    /// # Errors
    /// When the folder cannot take a non-replacing rename, or a probe file cannot be written.
    fn probe(&self, seek: SeekNeed) -> Result<bool, EncodeError> {
        let [first, second] = Siblings::of(&self.target.path)?.probes;
        for probe in [&first, &second] {
            match fs::remove_file(probe) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(output_error_at(probe, error)),
            }
        }
        let probed = self.probe_with(&first, &second, seek);
        let _ = fs::remove_file(&first);
        let _ = fs::remove_file(&second);
        probed
    }

    fn probe_with(&self, first: &Path, second: &Path, seek: SeekNeed) -> Result<bool, EncodeError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(first)
            .map_err(|error| output_error_at(first, error))?;
        let seekable = match seek {
            SeekNeed::NotNeeded => true,
            SeekNeed::Required => match rewrite_at_start(&mut file) {
                Ok(()) => !hooks::not_seekable(),
                Err(error) if cannot_seek(&error) => false,
                Err(error) => return Err(output_error_at(first, error)),
            },
        };
        drop(file);
        let keep_trying = || true;
        publish_no_replace(
            first,
            second,
            &RetryPolicy {
                budget: PROBE_RETRY_BUDGET,
                on_wait: &keep_trying,
            },
        )
        .map_err(|error| {
            EncodeError::Output(format!(
                "{} cannot take a finished file without replacing one: {error}",
                parent_dir(&self.target.path).display()
            ))
        })?;
        Ok(seekable)
    }

    /// The staging file when the folder cannot seek, the partial file otherwise.
    #[must_use]
    pub fn write_path(&self) -> &Path {
        self.staging
            .as_ref()
            .map_or(&self.path, |staging| &staging.path)
    }

    /// Opens [`Self::write_path`] for this process to write.
    ///
    /// # Errors
    /// When the file system refuses.
    pub fn open_file(&self) -> Result<File, EncodeError> {
        OpenOptions::new()
            .write(true)
            .open(self.write_path())
            .map_err(output_error)
    }

    /// Adds to a write failure that the output went to a staging file, since a small temporary
    /// directory can fill where the output folder would not.
    #[must_use]
    pub fn explain(&self, error: EncodeError) -> EncodeError {
        match (error, &self.staging) {
            (EncodeError::Adapter(message), Some(staging)) => EncodeError::Adapter(format!(
                "{message}; the output folder cannot be written in place, so this export was written to the staging file {} first",
                staging.path.display()
            )),
            (error, _) => error,
        }
    }

    /// Counts `bytes` handed to the writer of [`Self::write_path`], and syncs what was written once
    /// [`PERIODIC_SYNC_BYTES`] went since the last sync.
    ///
    /// # Errors
    /// When the sync fails.
    pub fn wrote(&mut self, bytes: u64) -> Result<(), EncodeError> {
        self.unsynced = self.unsynced.saturating_add(bytes);
        if self.unsynced < hooks::periodic_sync_bytes(&self.target.path) {
            return Ok(());
        }
        self.unsynced = 0;
        crate::encode_watch::beat_encode_call();
        self.sync_written().map_err(output_error)
    }

    fn sync_written(&mut self) -> std::io::Result<()> {
        let written = match &self.staging {
            // Opened for writing: Windows flushes only a handle that may write.
            Some(staging) => OpenOptions::new().write(true).open(&staging.path)?,
            None => self
                .lock
                .as_ref()
                .ok_or_else(|| std::io::Error::other("the partial file is no longer held"))?
                .try_clone()?,
        };
        let len = written.metadata()?.len();
        hooks::sync_delay(&self.target.path, len.saturating_sub(self.synced_len));
        written.sync_data()?;
        hooks::record("periodic sync");
        self.synced_len = len;
        Ok(())
    }

    /// Publishes the finished output after its writer closed it: copies any staging file into the
    /// partial, syncs it, moves it into place (retrying up to 10 s on Windows sharing conflicts
    /// while beating the encode watch), and syncs the folder.
    ///
    /// # Errors
    /// [`EncodeError::Cancelled`] when `cancel` was set before the file was moved into place (the
    /// partial and any staging file are removed). Any other failure keeps the finished file
    /// beside the target ([`EncodeError::Publish`]).
    pub fn finish(&mut self, cancel: &CancelToken) -> Result<PublishReport, EncodeError> {
        self.settle(cancel)?;
        self.place(cancel)
    }

    fn settle(&mut self, cancel: &CancelToken) -> Result<(), EncodeError> {
        if self.state != PartialState::Writing {
            return Err(EncodeError::Adapter(
                "the output was already finished".into(),
            ));
        }
        self.state = PartialState::Finished;
        if let Some(staging) = &self.staging {
            match self.copy_staging(&staging.path, cancel) {
                Ok(true) => {}
                Ok(false) => {
                    self.state = PartialState::Writing;
                    return Err(cancelled_after_discard(self.discard()));
                }
                Err(error) => return Err(self.keep_staging(&error)),
            }
        }
        let synced = self.sync();
        if cancel.is_cancelled() {
            self.state = PartialState::Writing;
            return Err(cancelled_after_discard(self.discard()));
        }
        synced.map_err(|message| self.keep(message))?;
        self.state = PartialState::Settled;
        Ok(())
    }

    fn place(&mut self, cancel: &CancelToken) -> Result<PublishReport, EncodeError> {
        let staged_locally = self.staging.is_some();
        self.state = PartialState::Finished;
        let beat_unless_cancelled = || {
            crate::encode_watch::beat_encode_call();
            !cancel.is_cancelled()
        };
        let retry = RetryPolicy {
            budget: PUBLISH_RETRY_BUDGET,
            on_wait: &beat_unless_cancelled,
        };
        match self.publish(&retry) {
            Ok(published) => {
                self.state = PartialState::Published;
                drop(self.lock.take());
                self.remove_staging();
                crate::encode_watch::beat_encode_call();
                #[cfg(unix)]
                if let Err(error) = sync_directory(parent_dir(&self.target.path)) {
                    alpha2_os::diagnostic!(
                        "alpha2: {} is in place, but syncing its folder failed: {error}",
                        self.target.path.display()
                    );
                }
                Ok(PublishReport {
                    method: published.method,
                    staged_locally,
                    retries: published.retries,
                })
            }
            Err(_) if cancel.is_cancelled() => {
                self.state = PartialState::Writing;
                Err(cancelled_after_discard(self.discard()))
            }
            Err(message) => Err(self.keep(message)),
        }
    }

    /// Copies the staging file into the partial through the lock handle: an in-order FUSE server
    /// may upload on every write-handle close, so a second handle would race. Returns `false`
    /// when `cancel` stopped it.
    fn copy_staging(&self, staging: &Path, cancel: &CancelToken) -> Result<bool, String> {
        let mut source = File::open(staging).map_err(|error| error.to_string())?;
        let mut lock = self
            .lock
            .as_ref()
            .ok_or_else(|| "the partial file is no longer held".to_owned())?;
        lock.seek(SeekFrom::Start(0))
            .map_err(|error| error.to_string())?;
        let mut chunk = vec![0_u8; STAGING_COPY_CHUNK];
        let mut unsynced = 0_u64;
        loop {
            crate::encode_watch::beat_encode_call();
            if cancel.is_cancelled() {
                return Ok(false);
            }
            let read = source
                .read(&mut chunk)
                .map_err(|error| format!("reading {}: {error}", staging.display()))?;
            if read == 0 {
                return Ok(true);
            }
            lock.write_all(&chunk[..read])
                .map_err(|error| format!("writing {}: {error}", self.path.display()))?;
            unsynced = unsynced.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
            if unsynced >= hooks::periodic_sync_bytes(&self.target.path) {
                crate::encode_watch::beat_encode_call();
                hooks::sync_delay(&self.target.path, unsynced);
                lock.sync_data()
                    .map_err(|error| format!("syncing {}: {error}", self.path.display()))?;
                unsynced = 0;
            }
        }
    }

    fn sync(&self) -> Result<(), String> {
        let lock = self
            .lock
            .as_ref()
            .ok_or_else(|| "the partial file is no longer held".to_owned())?;
        crate::encode_watch::beat_encode_call();
        if self.staging.is_none() {
            let len = lock
                .metadata()
                .map_or(self.synced_len, |metadata| metadata.len());
            hooks::sync_delay(&self.target.path, len.saturating_sub(self.synced_len));
        }
        lock.sync_all()
            .map_err(|error| format!("syncing {}: {error}", self.path.display()))?;
        hooks::record("sync");
        crate::encode_watch::beat_encode_call();
        Ok(())
    }

    fn publish(&self, retry: &RetryPolicy<'_>) -> Result<Published, String> {
        let final_path = self.target.path.as_path();
        let published = match self.target.existing {
            ExistingOutput::Refuse => {
                publish_no_replace(&self.path, final_path, retry).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        format!(
                            "a file appeared at {} while this export ran; it was left as it is",
                            final_path.display()
                        )
                    } else {
                        format!("{}: {error}", final_path.display())
                    }
                })
            }
            // Changes between this check and the rename are not guarded:
            // the caller chose to replace.
            ExistingOutput::Replace => replaceable(final_path).and_then(|()| {
                alpha2_os::publish_replace(&self.path, final_path, retry)
                    .map_err(|error| format!("{}: {error}", final_path.display()))
            }),
        }?;
        hooks::record("rename");
        Ok(published)
    }

    /// Moves the finished partial to the first free kept name after a failed
    /// publish, and releases it.
    fn keep(&mut self, message: String) -> EncodeError {
        let kept = self.move_aside(&self.path);
        self.state = PartialState::Kept;
        drop(self.lock.take());
        self.remove_staging();
        match kept {
            Ok(kept) => EncodeError::Publish {
                message,
                kept: Some(kept),
            },
            Err(error) => EncodeError::Publish {
                message: format!(
                    "{message}; moving it aside failed too ({error}), so it is left as {}, which the next export to this path removes",
                    self.path.display()
                ),
                kept: None,
            },
        }
    }

    fn keep_staging(&mut self, error: &str) -> EncodeError {
        let staging = self.staging.take();
        self.state = PartialState::Writing;
        let _ = self.discard();
        self.state = PartialState::Kept;
        let message = format!(
            "{}: copying the finished render into {} failed: {error}",
            self.target.path.display(),
            self.path.display()
        );
        match staging.map(Staging::keep) {
            None => EncodeError::Publish {
                message,
                kept: None,
            },
            Some(Ok(kept)) => EncodeError::Publish {
                message,
                kept: Some(kept),
            },
            Some(Err((staging, error))) => EncodeError::Publish {
                message: format!(
                    "{message}; renaming it failed too ({error}), so it is left as {}, which the next staged export removes",
                    staging.display()
                ),
                kept: None,
            },
        }
    }

    /// Renames `source` to the first free kept name beside the target
    /// without replacing, returning it.
    fn move_aside(&self, source: &Path) -> Result<PathBuf, String> {
        let beat = || {
            crate::encode_watch::beat_encode_call();
            true
        };
        let retry = RetryPolicy {
            budget: PUBLISH_RETRY_BUDGET,
            on_wait: &beat,
        };
        for n in 1..=KEPT_NAMES {
            let kept =
                sibling_path(&self.target.path, &kept_tag(n)).map_err(|error| error.to_string())?;
            match publish_no_replace(source, &kept, &retry) {
                Ok(_) => return Ok(kept),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(format!("{}: {error}", kept.display())),
            }
        }
        Err(format!(
            "every kept name from {} to {} is taken",
            kept_tag(1),
            kept_tag(KEPT_NAMES)
        ))
    }

    fn remove_staging(&mut self) {
        if let Some(staging) = self.staging.take() {
            let _ = fs::remove_file(&staging.path);
        }
    }

    /// Removes the partial of an output that will not finish.
    ///
    /// The partial is first renamed, still locked, to a process-private name and removed after
    /// the lock closes, so no other export takes the name over and a FUSE server that writes
    /// back on close writes back the discard name. If the rename fails it is removed under its
    /// own name. A finished output is kept instead and its path printed to stderr, since no
    /// caller receives the error.
    ///
    /// # Errors
    /// When the file system refuses the removal.
    pub fn discard(&mut self) -> Result<(), EncodeError> {
        match self.state {
            PartialState::Writing | PartialState::Settled => {}
            PartialState::Finished => {
                let kept = self.keep("the export stopped before its output was published".into());
                alpha2_os::diagnostic!("alpha2: {kept}");
                return Ok(());
            }
            PartialState::Published | PartialState::Kept | PartialState::Discarded => {
                return Ok(());
            }
        }
        self.state = PartialState::Discarded;
        self.remove_staging();
        let Some(lock) = self.lock.take() else {
            return Ok(());
        };
        let discard = discard_path(&self.path);
        let (removed, at) = if publish_no_replace(&self.path, &discard, &RetryPolicy::NONE).is_ok()
        {
            close_lock(lock, &discard);
            let keep_trying = || true;
            let retry = RetryPolicy {
                budget: PUBLISH_RETRY_BUDGET,
                on_wait: &keep_trying,
            };
            let removed =
                alpha2_os::with_publish_retries(&retry, || fs::remove_file(&discard)).map(|_| ());
            (removed, discard)
        } else {
            let removed = fs::remove_file(&self.path);
            close_lock(lock, &self.path);
            (removed, self.path.clone())
        };
        match removed {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(output_error_at(&at, error)),
        }
    }
}

impl Drop for PartialOutput {
    fn drop(&mut self) {
        let _ = self.discard();
    }
}

/// Why [`publish_together`] stopped.
#[derive(Debug)]
pub struct PublishStopped {
    /// What failed.
    pub error: EncodeError,
    /// The outputs already in place, in the order given; empty for a cancel.
    pub in_place: Vec<PathBuf>,
}

/// Publishes the finished outputs of one request in the order given, each as
/// [`PartialOutput::finish`] does, but moves none into place before all are synced. A `cancel` that
/// comes after the first move is too late.
///
/// # Errors
/// When one failed or `cancel` was set before the first move. The outputs not yet in place are then
/// removed, except one that failed, which is kept beside its target ([`EncodeError::Publish`]).
pub fn publish_together(
    outputs: &mut [&mut PartialOutput],
    cancel: &CancelToken,
) -> Result<(), PublishStopped> {
    let mut in_place = Vec::new();
    let published = move_all(outputs, cancel, &mut in_place);
    published.map_err(|error| {
        for output in outputs {
            let _ = output.discard();
        }
        PublishStopped { error, in_place }
    })
}

fn move_all(
    outputs: &mut [&mut PartialOutput],
    cancel: &CancelToken,
    in_place: &mut Vec<PathBuf>,
) -> Result<(), EncodeError> {
    for output in &mut *outputs {
        output.settle(cancel)?;
    }
    if cancel.is_cancelled() {
        return Err(EncodeError::Cancelled);
    }
    let too_late = CancelToken::default();
    for output in outputs {
        output.place(&too_late)?;
        in_place.push(output.target.path.clone());
    }
    Ok(())
}

/// [`EncodeError::Cancelled`] whatever removing a cancelled output's files did. A failed removal
/// is logged; the next claim of the output removes the partial as stale.
#[must_use]
pub fn cancelled_after_discard(cleanup: Result<(), EncodeError>) -> EncodeError {
    if let Err(error) = cleanup {
        alpha2_os::diagnostic!("alpha2: a cancelled output left its partial file: {error}");
    }
    EncodeError::Cancelled
}

/// Closes the lock handle of a partial file now named `name`.
fn close_lock(lock: File, name: &Path) {
    drop(lock);
    hooks::lock_closed(name);
}

/// Writes two bytes, rewrites the first and syncs, as an MP4 muxer or WAV writer does.
fn rewrite_at_start(file: &mut File) -> std::io::Result<()> {
    file.write_all(&[0, 0])?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&[1])?;
    file.sync_all()
}

/// Whether `error` means no rewriting at an earlier offset: `ESPIPE`, `EINVAL` or
/// `ENOTSUP`/`EOPNOTSUPP` (in-order FUSE servers), matched by kind for portability.
fn cannot_seek(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotSeekable
            | std::io::ErrorKind::InvalidInput
            | std::io::ErrorKind::Unsupported
    )
}

struct Staging {
    path: PathBuf,
    _lock: File,
}

impl Staging {
    fn create(final_path: &Path) -> Result<Self, EncodeError> {
        let folder = std::env::temp_dir();
        remove_abandoned_staging(&folder);
        let extension = final_path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("bin");
        for _ in 0..CLAIM_ATTEMPTS {
            let path = scratch_in(&folder, STAGING_PREFIX, extension);
            let mut options = OpenOptions::new();
            options.read(true).write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let file = match options.open(&path) {
                Ok(file) => file,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(output_error_at(&path, error)),
            };
            let folder_has_no_locks = match alpha2_os::try_lock_exclusive(&file) {
                Ok(true) => false,
                Ok(false) => continue,
                Err(_) => true,
            };
            let cleaned_before_locked = !alpha2_os::same_file(&file, &path).unwrap_or(false);
            if folder_has_no_locks || !cleaned_before_locked {
                return Ok(Self { path, _lock: file });
            }
        }
        Err(EncodeError::Output(
            "no staging file could be created in the temporary directory".into(),
        ))
    }

    fn keep(self) -> Result<PathBuf, (PathBuf, std::io::Error)> {
        let folder = parent_dir(&self.path);
        let extension = self
            .path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("bin");
        let kept = scratch_in(folder, KEPT_STAGING_PREFIX, extension);
        match publish_no_replace(&self.path, &kept, &RetryPolicy::NONE) {
            Ok(_) => Ok(kept),
            Err(error) => Err((self.path, error)),
        }
    }
}

fn scratch_in(folder: &Path, prefix: &str, extension: &str) -> PathBuf {
    let n = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
    folder.join(format!("{prefix}{}-{n}.{extension}", std::process::id()))
}

fn remove_abandoned_staging(folder: &Path) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let named = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(STAGING_PREFIX));
        if !named || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
            continue;
        };
        if matches!(alpha2_os::try_lock_exclusive(&file), Ok(true))
            && alpha2_os::same_file(&file, &path).unwrap_or(false)
            && fs::remove_file(&path).is_ok()
        {
            alpha2_os::diagnostic!(
                "alpha2: removed {}, a staging file no running export holds",
                path.display()
            );
        }
    }
}

/// Warns on stderr that the file to replace is open without delete sharing, so the publish waits.
#[cfg(windows)]
fn warn_if_held(final_path: &Path) {
    use std::os::windows::fs::OpenOptionsExt;
    const DELETE: u32 = 0x0001_0000;
    const SHARE_READ_WRITE_DELETE: u32 = 0x1 | 0x2 | 0x4;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    if let Err(error) = OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(SHARE_READ_WRITE_DELETE)
        .open(final_path)
        && error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
    {
        alpha2_os::diagnostic!(
            "alpha2: {} is open in another program; the export will wait up to {} s for it when it finishes",
            final_path.display(),
            PUBLISH_RETRY_BUDGET.as_secs()
        );
    }
}

/// [`alpha2_os::publish_no_replace`], or what a test made it answer.
fn publish_no_replace(
    from: &Path,
    to: &Path,
    retry: &RetryPolicy<'_>,
) -> std::io::Result<Published> {
    if let Some(error) = hooks::publish_failure(to) {
        return Err(error);
    }
    alpha2_os::publish_no_replace(from, to, retry)
}

/// [`alpha2_os::sync_directory`], recorded for a test.
#[cfg(unix)]
fn sync_directory(dir: &Path) -> std::io::Result<()> {
    alpha2_os::sync_directory(dir)?;
    hooks::record("directory sync");
    Ok(())
}

/// Refuses a `final_path` that is not a regular file (symlink, device, FIFO, socket,
/// directory). Nothing there is fine.
fn replaceable(final_path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(final_path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        Ok(_) => Err(format!(
            "refusing to replace {}: not a regular file",
            final_path.display()
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", final_path.display())),
    }
}

/// Writes a whole file at `target`, published only once `write` has filled the claimed partial,
/// with the same claim, sync and publish as a video output. A write failure removes the partial and
/// leaves the target untouched. The target is checked before writing and again at the rename.
///
/// # Errors
/// When the target refuses what is at its path, a live export holds the partial
/// ([`PARTIAL_OUTPUT_IN_USE`]), `write` fails, or the file system refuses; [`EncodeError::Publish`]
/// when the written file was kept beside the target.
pub fn write_whole(
    target: impl Into<OutputTarget>,
    write: impl FnOnce(&mut File) -> Result<(), String>,
) -> Result<PublishReport, EncodeError> {
    let target = target.into();
    let mut partial = PartialOutput::claim(&target, SeekNeed::NotNeeded)?;
    let mut file = partial.open_file()?;
    write(&mut file).map_err(|error| output_error_at(partial.write_path(), error))?;
    drop(file);
    partial.finish(&CancelToken::default())
}

/// Writes straight-alpha 8-bit RGBA `rgba` as a PNG at `target`, published whole or not at
/// all like [`write_whole`].
///
/// # Errors
/// When `rgba` is not `width` x `height` pixels, or as [`write_whole`].
pub fn write_png(
    target: impl Into<OutputTarget>,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<PublishReport, EncodeError> {
    let expected = u64::from(width) * u64::from(height) * 4;
    if u64::try_from(rgba.len()).ok() != Some(expected) {
        return Err(EncodeError::Adapter(format!(
            "a {width}x{height} RGBA image is {expected} bytes, not {}",
            rgba.len()
        )));
    }
    write_whole(target, |file| {
        let mut buffered = std::io::BufWriter::new(file);
        encode_png(&mut buffered, width, height, rgba)?;
        buffered
            .into_inner()
            .map(|_| ())
            .map_err(|error| error.error().to_string())
    })
}

/// Straight-alpha 8-bit RGBA `rgba` as the bytes of a PNG [`write_png`] would write.
///
/// # Errors
/// When `rgba` is not `width` x `height` pixels.
pub fn png_bytes(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = u64::from(width) * u64::from(height) * 4;
    if u64::try_from(rgba.len()).ok() != Some(expected) {
        return Err(format!(
            "a {width}x{height} RGBA image is {expected} bytes, not {}",
            rgba.len()
        ));
    }
    let mut bytes = Vec::new();
    encode_png(&mut bytes, width, height, rgba)?;
    Ok(bytes)
}

fn encode_png(
    output: &mut impl std::io::Write,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<(), String> {
    let mut encoder = png::Encoder::new(output, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    // The pixels are display-encoded sRGB; tag them rather than leaving viewers to assume it.
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header().map_err(|error| error.to_string())?;
    writer
        .write_image_data(rgba)
        .map_err(|error| error.to_string())?;
    writer.finish().map_err(|error| error.to_string())
}

/// Removes a sibling partial file left by an interrupted transactional export.
///
/// A partial a live export holds is not touched. Returns `false` when no partial exists.
///
/// # Errors
/// [`PARTIAL_OUTPUT_IN_USE`] when a live export holds it; an encoder error for an invalid target
/// path or a file-system failure.
pub fn remove_stale_partial_output(path: impl AsRef<Path>) -> Result<bool, EncodeError> {
    let partial = partial_output_path(path.as_ref())?;
    let Some((file, _)) = lock_partial(&partial, false, &mut alpha2_os::try_lock_exclusive)? else {
        return Ok(false);
    };
    let removed = fs::remove_file(&partial);
    drop(file);
    match removed {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(output_error(error)),
    }
}

/// Test hooks for this thread's publishes; no-ops outside tests.
#[cfg(not(any(test, feature = "test-hooks")))]
mod hooks {
    use std::path::Path;

    pub(super) fn publish_failure(_to: &Path) -> Option<std::io::Error> {
        None
    }

    pub(super) fn not_seekable() -> bool {
        false
    }

    pub(super) fn record(_event: &'static str) {}

    pub(super) fn lock_closed(_name: &Path) {}

    pub(super) const fn periodic_sync_bytes(_path: &Path) -> u64 {
        super::PERIODIC_SYNC_BYTES
    }

    pub(super) const fn sync_delay(_path: &Path, _bytes: u64) {}
}

/// Test hooks for this thread's publishes. Test builds only.
#[cfg(any(test, feature = "test-hooks"))]
#[allow(missing_docs)]
pub mod hooks {
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};

    /// What [`ON_LOCK_CLOSE`] calls.
    pub type LockCloseHook = Box<dyn Fn(&Path)>;

    pub type EventHook = Box<dyn Fn(&'static str)>;

    thread_local! {
        /// A no-replace publish to this path fails with this OS error.
        pub static FAIL_PUBLISH_TO: RefCell<Option<(PathBuf, i32)>> =
            const { RefCell::new(None) };
        /// The claim's probe reports a folder that cannot seek.
        pub static NOT_SEEKABLE: Cell<bool> = const { Cell::new(false) };
        /// The publish steps taken, in order, when `Some`.
        pub static EVENTS: RefCell<Option<Vec<&'static str>>> =
            const { RefCell::new(None) };
        pub static ON_EVENT: RefCell<Option<EventHook>> = const { RefCell::new(None) };
        /// Called with a partial file's name when its lock handle closes.
        pub static ON_LOCK_CLOSE: RefCell<Option<LockCloseHook>> =
            const { RefCell::new(None) };
    }

    pub(super) fn publish_failure(to: &Path) -> Option<std::io::Error> {
        FAIL_PUBLISH_TO.with_borrow(|fail| {
            fail.as_ref()
                .filter(|(path, _)| path == to)
                .map(|(_, code)| std::io::Error::from_raw_os_error(*code))
        })
    }

    pub(super) fn not_seekable() -> bool {
        NOT_SEEKABLE.get()
    }

    pub(super) fn record(event: &'static str) {
        EVENTS.with_borrow_mut(|events| {
            if let Some(events) = events {
                events.push(event);
            }
        });
        ON_EVENT.with_borrow(|hook| {
            if let Some(hook) = hook {
                hook(event);
            }
        });
    }

    pub(super) fn lock_closed(name: &Path) {
        ON_LOCK_CLOSE.with_borrow(|hook| {
            if let Some(hook) = hook {
                hook(name);
            }
        });
    }

    static SLOW_OUTPUTS: std::sync::Mutex<Vec<(PathBuf, u64, u64)>> =
        std::sync::Mutex::new(Vec::new());

    fn slow_outputs() -> std::sync::MutexGuard<'static, Vec<(PathBuf, u64, u64)>> {
        SLOW_OUTPUTS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A slow destination for the output at this path, until dropped.
    #[must_use]
    pub struct SlowOutput(PathBuf);

    impl SlowOutput {
        pub fn new(path: &Path, bytes_between_syncs: u64, sync_nanos_per_kib: u64) -> Self {
            slow_outputs().push((path.to_owned(), bytes_between_syncs, sync_nanos_per_kib));
            Self(path.to_owned())
        }
    }

    impl Drop for SlowOutput {
        fn drop(&mut self) {
            slow_outputs().retain(|(path, _, _)| *path != self.0);
        }
    }

    fn slow_sync(path: &Path) -> Option<(u64, u64)> {
        slow_outputs()
            .iter()
            .find(|(slow, _, _)| slow == path)
            .map(|&(_, interval, nanos)| (interval, nanos))
    }

    pub(super) fn periodic_sync_bytes(path: &Path) -> u64 {
        slow_sync(path).map_or(super::PERIODIC_SYNC_BYTES, |(interval, _)| interval)
    }

    pub(super) fn sync_delay(path: &Path, bytes: u64) {
        if let Some((_, nanos)) = slow_sync(path) {
            std::thread::sleep(std::time::Duration::from_nanos(
                nanos.saturating_mul(bytes / 1024),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{Read, Write};

    use super::*;

    #[test]
    fn an_output_is_synced_while_it_is_written_and_the_final_sync_covers_the_rest() {
        let path = final_path("periodic-sync");
        let _syncs = hooks::SlowOutput::new(&path, 1 << 20, 0);
        hooks::EVENTS.set(Some(Vec::new()));
        let mut partial =
            PartialOutput::claim(&OutputTarget::from(&path), SeekNeed::Required).expect("claim");
        let mut file = partial.open_file().expect("open");
        let chunk = vec![7_u8; 64 << 10];
        for _ in 0..56 {
            file.write_all(&chunk).expect("write");
            partial.wrote(64 << 10).expect("periodic sync");
        }
        drop(file);
        partial.finish(&CancelToken::default()).expect("publish");
        let events = hooks::EVENTS.take().expect("events");
        let mut expected = vec!["periodic sync"; 3];
        expected.extend(["sync", "rename"]);
        if cfg!(unix) {
            expected.push("directory sync");
        }
        assert_eq!(events, expected);
        assert_eq!(fs::metadata(&path).expect("published").len(), 56 << 16);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn a_cancel_after_the_sync_publishes_nothing() {
        for (cancelled_at, published) in [("sync", false), ("rename", true)] {
            let path = final_path(&format!("cancel-at-{cancelled_at}"));
            fs::write(&path, b"earlier").expect("the earlier file");
            let target = OutputTarget {
                path: path.clone(),
                existing: ExistingOutput::Replace,
            };
            let mut partial = PartialOutput::claim(&target, SeekNeed::Required).expect("claim");
            partial
                .open_file()
                .expect("open")
                .write_all(b"new")
                .expect("write");
            let cancel = CancelToken::default();
            let token = cancel.clone();
            hooks::ON_EVENT.set(Some(Box::new(move |event| {
                if event == cancelled_at {
                    token.cancel();
                }
            })));
            let finished = partial.finish(&cancel);
            hooks::ON_EVENT.set(None);
            assert!(cancel.is_cancelled(), "{cancelled_at} was not reached");
            if published {
                finished.expect("a cancel after the rename is too late");
                assert_eq!(fs::read(&path).expect("read"), b"new");
            } else {
                assert!(
                    matches!(finished, Err(EncodeError::Cancelled)),
                    "{finished:?}"
                );
                assert_eq!(fs::read(&path).expect("read"), b"earlier");
            }
            assert!(!partial.path.exists(), "{cancelled_at}");
            fs::remove_file(&path).ok();
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_output_path_that_is_a_broken_link_is_refused_before_the_render() {
        let path = final_path("broken-link");
        let target = final_path("broken-link-target");
        std::os::unix::fs::symlink(&target, &path).expect("link");
        for existing in [ExistingOutput::Replace, ExistingOutput::Refuse] {
            let output = OutputTarget {
                path: path.clone(),
                existing,
            };
            let claimed = PartialOutput::claim(&output, SeekNeed::NotNeeded);
            assert!(claimed.is_err(), "{existing:?}");
        }
        fs::remove_file(&path).expect("the link is left as it was");
        assert!(!target.exists());
    }

    fn staged_claim(path: &Path) -> PartialOutput {
        hooks::NOT_SEEKABLE.set(true);
        let claimed = PartialOutput::claim(&OutputTarget::from(path), SeekNeed::Required);
        hooks::NOT_SEEKABLE.set(false);
        let claimed = claimed.expect("claim");
        assert_ne!(
            claimed.write_path(),
            claimed.path,
            "the output was not staged"
        );
        claimed
            .open_file()
            .expect("open")
            .write_all(b"rendered")
            .expect("write");
        claimed
    }

    #[test]
    fn the_next_staged_claim_removes_what_a_killed_export_left() {
        let path = final_path("staged-killed");
        let mut killed = staged_claim(&path);
        let (staging, partial) = (killed.write_path().to_owned(), killed.path.clone());
        drop((killed.lock.take(), killed.staging.take()));
        std::mem::forget(killed);
        assert!(staging.exists() && partial.exists());

        let mut next = staged_claim(&path);
        next.finish(&CancelToken::default()).expect("publish");
        assert_eq!(fs::read(&path).expect("published"), b"rendered");
        let left = (partial.exists(), staging.exists());
        fs::remove_file(&path).ok();
        assert_eq!(
            left,
            (false, false),
            "(partial, staging) of the killed export"
        );
    }

    #[test]
    fn a_live_staging_file_and_a_kept_one_are_left_alone() {
        let paths = ["staged-live", "staged-kept", "staged-next"].map(final_path);
        let live = staged_claim(&paths[0]);
        let mut kept = staged_claim(&paths[1]);
        let staging = kept.write_path().to_owned();
        let Err(EncodeError::Publish {
            kept: Some(kept), ..
        }) = Err::<(), _>(kept.keep_staging("the copy failed"))
        else {
            panic!("the staging file is kept");
        };
        assert!(!staging.exists(), "{}", staging.display());
        drop(staged_claim(&paths[2]));
        assert!(live.write_path().exists());
        assert_eq!(fs::read(&kept).expect("the kept render"), b"rendered");
        fs::remove_file(&kept).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_staging_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let claimed = staged_claim(&final_path("staged-private"));
        let mode = fs::metadata(claimed.write_path())
            .expect("metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn a_cancel_during_the_staging_copy_publishes_nothing_and_removes_both_files() {
        let path = final_path("staged-cancel");
        hooks::NOT_SEEKABLE.set(true);
        let claimed = PartialOutput::claim(&OutputTarget::from(&path), SeekNeed::Required);
        hooks::NOT_SEEKABLE.set(false);
        let mut partial = claimed.expect("claim");
        let staging = partial.write_path().to_owned();
        assert_ne!(staging, partial.path, "the output was not staged");
        let mut writer = partial.open_file().expect("the staging file opens");
        writer
            .write_all(&vec![7_u8; 3 * STAGING_COPY_CHUNK])
            .expect("three chunks");
        drop(writer);
        let cancel = CancelToken::default();
        let beats = std::cell::Cell::new(0);
        let watched = cancel.clone();
        // The copy beats once before each chunk: cancel after the first chunk is copied.
        let _watch = crate::encode_watch::watch_encode_calls(move || {
            beats.set(beats.get() + 1);
            if beats.get() == 2 {
                watched.cancel();
            }
        });
        assert!(matches!(
            partial.finish(&cancel),
            Err(EncodeError::Cancelled)
        ));
        assert!(!path.exists(), "the cancelled copy was published");
        assert!(!partial.path.exists(), "the partial was left");
        assert!(!staging.exists(), "the staging file was left");
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_publish_whose_partial_cannot_be_removed_is_cancelled() {
        use std::os::unix::fs::PermissionsExt;
        let directory =
            std::env::temp_dir().join(format!("alpha2-cancel-discard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir(&directory).expect("folder");
        let path = directory.join("out.mp4");
        let mut partial =
            PartialOutput::claim(&OutputTarget::from(&path), SeekNeed::Required).expect("claim");
        partial
            .open_file()
            .expect("open")
            .write_all(b"rendered")
            .expect("write");
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o555)).expect("read only");
        let cancel = CancelToken::default();
        cancel.cancel();
        let finished = partial.finish(&cancel);
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).expect("restore");
        drop(partial);
        let _ = fs::remove_dir_all(&directory);
        assert!(
            matches!(finished, Err(EncodeError::Cancelled)),
            "{finished:?}"
        );
    }

    /// A unique final path in the temporary directory, with neither it nor its partial present.
    fn final_path(label: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("alpha2-claim-{label}-{}.mp4", std::process::id()));
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(partial_output_path(&path).expect("partial path"));
        path
    }

    /// The lock of a file system without working locks (`ENOLCK` on Linux).
    fn no_locks(_: &File) -> std::io::Result<bool> {
        Err(std::io::Error::other("No locks available"))
    }

    #[test]
    fn a_partial_the_claim_created_and_could_not_lock_is_removed() {
        let path = final_path("unlockable");
        let partial = partial_output_path(&path).expect("partial path");
        let Err(error) =
            PartialOutput::claim_partial_locking(&OutputTarget::from(&path), &mut no_locks)
        else {
            panic!("a claim without a lock succeeded");
        };
        assert!(
            matches!(&error, EncodeError::Output(message) if message.contains(&partial.display().to_string())),
            "{error}"
        );
        assert!(
            !partial.exists(),
            "the refused claim left the partial it created"
        );
    }

    #[test]
    fn a_partial_that_was_there_is_left_when_the_lock_fails() {
        let path = final_path("unlockable-existing");
        let partial = partial_output_path(&path).expect("partial path");
        fs::write(&partial, b"another export's").expect("existing partial");
        assert!(
            PartialOutput::claim_partial_locking(&OutputTarget::from(&path), &mut no_locks)
                .is_err()
        );
        assert_eq!(
            fs::read(&partial).expect("still there"),
            b"another export's"
        );
        fs::remove_file(&partial).expect("clean up");
    }

    #[test]
    fn a_partial_its_holder_removes_while_it_is_claimed_is_claimed_new() {
        // The holder removes its partial and unlocks between this claim's open and lock. On CIFS
        // the removed file keeps its name until our handle closes, so the claim must not take it.
        let path = final_path("removed-while-claimed");
        let partial = partial_output_path(&path).expect("partial path");
        let target = OutputTarget::from(&path);
        let mut holder = Some(PartialOutput::claim(&target, SeekNeed::Required).expect("holder"));
        let claimed = PartialOutput::claim_partial_locking(&target, &mut |file| {
            drop(holder.take());
            alpha2_os::try_lock_exclusive(file)
        })
        .expect("claimed after the holder finished");
        assert!(holder.is_none());
        let mut writer = claimed.open_file().expect("the claimed partial opens");
        writer.write_all(b"new export").expect("write");
        drop(writer);
        let mut read = String::new();
        File::open(&partial)
            .and_then(|mut file| file.read_to_string(&mut read))
            .expect("read back");
        assert_eq!(read, "new export");
        drop(claimed);
        assert!(!partial.exists());
    }

    #[test]
    fn a_stale_partial_is_replaced_not_emptied() {
        let path = final_path("stale-replaced");
        let partial = partial_output_path(&path).expect("partial path");
        fs::write(&partial, b"what a killed export left").expect("stale partial");
        let stale = File::open(&partial).expect("the stale file");
        let claimed =
            PartialOutput::claim(&OutputTarget::from(&path), SeekNeed::Required).expect("claim");
        assert!(
            !alpha2_os::same_file(&stale, &partial).expect("identity"),
            "the stale file was reused"
        );
        let mut bytes = Vec::new();
        (&stale)
            .read_to_end(&mut bytes)
            .expect("read the stale file");
        assert_eq!(
            bytes, b"what a killed export left",
            "the stale file was emptied"
        );
        assert_eq!(fs::read(&partial).expect("new partial"), b"");
        drop(claimed);
        assert!(!partial.exists());
    }

    #[test]
    #[cfg(unix)]
    fn a_stale_partial_that_is_a_second_name_of_the_output_leaves_the_output_intact() {
        let path = final_path("stale-second-name");
        let partial = partial_output_path(&path).expect("partial path");
        fs::write(&path, b"the published output").expect("output");
        fs::hard_link(&path, &partial).expect("second name");
        let claimed = PartialOutput::claim(&OutputTarget::replacing(&path), SeekNeed::Required)
            .expect("claim");
        assert_eq!(
            fs::read(&path).expect("output"),
            b"the published output",
            "claiming the partial changed the output"
        );
        assert!(!alpha2_os::same_file_at(&path, &partial).expect("identity"));
        drop(claimed);
        assert!(!partial.exists());
        assert_eq!(fs::read(&path).expect("output"), b"the published output");
        fs::remove_file(&path).expect("clean up");
    }

    #[test]
    fn a_held_partial_is_refused_after_a_short_wait() {
        let path = final_path("held-refused");
        let target = OutputTarget::from(&path);
        let held = PartialOutput::claim(&target, SeekNeed::Required).expect("holder");
        let started = Instant::now();
        let refused = PartialOutput::claim(&target, SeekNeed::Required);
        let waited = started.elapsed();
        assert!(
            matches!(&refused, Err(EncodeError::OutputInUse(message)) if message.starts_with(PARTIAL_OUTPUT_IN_USE)),
            "{:?}",
            refused.err()
        );
        assert!(waited >= CLAIM_IN_USE_WAIT, "refused after {waited:?}");
        drop(held);
    }

    #[test]
    fn a_partial_released_within_the_wait_is_claimed() {
        let path = final_path("held-released");
        let partial = partial_output_path(&path).expect("partial path");
        let holder = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&partial)
            .expect("holder's partial");
        assert!(alpha2_os::try_lock_exclusive(&holder).expect("holder's lock"));
        let released = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(holder);
        });
        let claimed = PartialOutput::claim(&OutputTarget::from(&path), SeekNeed::Required)
            .expect("claimed once the holder let go");
        released.join().expect("holder");
        drop(claimed);
        assert!(!partial.exists());
    }

    #[test]
    #[cfg(windows)]
    fn a_partial_another_program_holds_open_briefly_is_claimed() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        const FILE_SHARE_WRITE: u32 = 2;
        for share in [FILE_SHARE_READ, FILE_SHARE_READ | FILE_SHARE_WRITE] {
            let path = final_path(&format!("held-open-{share}"));
            let partial = partial_output_path(&path).expect("partial path");
            fs::write(&partial, b"").expect("partial");
            let reader = OpenOptions::new()
                .read(true)
                .share_mode(share)
                .open(&partial)
                .expect("reader");
            let released = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(300));
                drop(reader);
            });
            let claimed = PartialOutput::claim(&OutputTarget::from(&path), SeekNeed::Required)
                .unwrap_or_else(|error| panic!("share {share}: {error}"));
            released.join().expect("reader");
            drop(claimed);
            assert!(!partial.exists(), "share {share}");
        }
    }

    #[test]
    fn a_name_near_the_limit_gets_a_shortened_partial_name() {
        let directory = std::env::temp_dir();
        let limit = alpha2_os::name_limit(&directory);
        // A name 247 long in the folder's unit, which `.a2partial.mp4` pushes past 255:
        // 81 three-byte Hangul syllables where the limit counts bytes, 243 where it
        // counts UTF-16 units (Windows).
        let syllables = match limit.unit {
            alpha2_os::NameUnit::Bytes => 81,
            alpha2_os::NameUnit::Utf16 => 243,
        };
        let name = format!("{}.mp4", "\u{d55c}".repeat(syllables));
        assert_eq!(limit.length(&name), 247);
        let path = directory.join(&name);
        let _ = fs::remove_file(&path);
        let partial = partial_output_path(&path).expect("partial path");
        assert_eq!(
            partial,
            partial_output_path(&path).expect("again"),
            "deterministic"
        );
        let siblings = [
            partial.clone(),
            sibling_path(&path, &kept_tag(1)).expect("kept"),
            sibling_path(&path, &kept_tag(KEPT_NAMES)).expect("last kept"),
            sibling_path(&path, TAG_PROBE[0]).expect("probe"),
            sibling_path(&path, TAG_PROBE[1]).expect("probe"),
        ];
        for sibling in &siblings {
            let sibling_name = sibling
                .file_name()
                .and_then(|name| name.to_str())
                .expect("name");
            assert!(
                limit.length(sibling_name) <= limit.max.min(255),
                "{sibling_name} is {} long",
                limit.length(sibling_name)
            );
            assert!(sibling_name.contains('~'), "{sibling_name}");
        }
        let partial_name = partial
            .file_name()
            .and_then(|name| name.to_str())
            .expect("name");
        assert!(partial_name.starts_with('\u{d55c}'), "{partial_name}");
        assert!(partial_name.ends_with(".a2partial.mp4"), "{partial_name}");

        let mut claimed =
            PartialOutput::claim(&OutputTarget::from(&path), SeekNeed::Required).expect("claim");
        assert!(partial.exists());
        // A crash leaves it unlocked; the remover derives the same name.
        drop(claimed.lock.take());
        claimed.state = PartialState::Kept;
        drop(claimed);
        assert!(remove_stale_partial_output(&path).expect("stale partial"));
        assert!(!partial.exists());

        let short = directory.join("short.mp4");
        assert_eq!(
            partial_output_path(&short).expect("partial path"),
            directory.join("short.a2partial.mp4")
        );
    }

    #[test]
    fn a_discarded_partial_leaves_nothing_even_when_its_name_is_recreated_on_close() {
        // A FUSE server that writes back on last handle close recreates it under its current name.
        let path = final_path("recreated-on-close");
        let partial = partial_output_path(&path).expect("partial path");
        let closed_as = std::rc::Rc::new(RefCell::new(None));
        let record = std::rc::Rc::clone(&closed_as);
        hooks::ON_LOCK_CLOSE.set(Some(Box::new(move |name: &Path| {
            fs::write(name, b"written back").expect("write back");
            *record.borrow_mut() = Some(name.to_owned());
        })));
        let claimed =
            PartialOutput::claim(&OutputTarget::from(&path), SeekNeed::Required).expect("claim");
        drop(claimed);
        hooks::ON_LOCK_CLOSE.set(None);
        let closed_as = closed_as.borrow().clone().expect("the lock closed");
        assert_ne!(
            closed_as, partial,
            "the lock closed under the partial's name"
        );
        assert!(!partial.exists(), "the partial name came back");
        assert!(
            !closed_as.exists(),
            "the written-back discard name was left"
        );
    }

    #[test]
    fn a_png_keeps_its_pixels_and_its_srgb_tag() {
        const WIDTH: u32 = 257;
        const HEIGHT: u32 = 96;
        let mut noise = 0x9e37_79b9_u32;
        let mut rgba = Vec::new();
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                noise ^= noise << 13;
                noise ^= noise >> 17;
                noise ^= noise << 5;
                rgba.extend_from_slice(&match y / 32 {
                    0 => noise.to_le_bytes(),
                    1 => [x.to_le_bytes()[0], y.to_le_bytes()[0], 128, 255],
                    _ => [200, 100, 50, 0],
                });
            }
        }
        let png = png_bytes(WIDTH, HEIGHT, &rgba).expect("encode");
        let mut reader = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .expect("header");
        assert_eq!(
            reader.info().srgb,
            Some(png::SrgbRenderingIntent::Perceptual)
        );
        let mut read = vec![0; reader.output_buffer_size().expect("size")];
        let frame = reader.next_frame(&mut read).expect("pixels");
        assert_eq!((frame.width, frame.height), (WIDTH, HEIGHT));
        assert_eq!(read, rgba);
    }
}
