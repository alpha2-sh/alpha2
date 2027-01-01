//! Fetches plugin files into a private cache keyed by SHA-256. A manifest is named by `https:`
//! URL, `file:` URL or path, and names its artifacts and resources by paths under itself or
//! `https:` URLs.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use alpha2_engine::extract::{MAX_MANIFEST_BYTES, Reference, reference};
use alpha2_host_plugins::{
    Fetch, Fetched, HashStamp, PartialFile, PluginError, VerifiedFiles, codes, own_name, sha256_hex,
};
use alpha2_media::{CancelToken, shown_url};
use alpha2_os::open_regular;
use sha2::{Digest, Sha256};

use crate::net_policy::{AddressRefused, Network, NoRoute, PrivateAddresses, ProxyChoice, roots};
use crate::plugin_policy::{Origin, PluginPolicy};

/// How long one download may take, connecting included.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const WAIT_TIMEOUT: Duration = Duration::from_secs(30);
/// The cache size past which least recently used files are removed, when
/// `ALPHA2_PLUGIN_CACHE_QUOTA` names none.
const DEFAULT_CACHE_QUOTA: u64 = 4 * 1024 * 1024 * 1024;
/// Files used this recently are never evicted, so a host sharing the cache keeps a file between
/// its check and its read.
const EVICTION_GRACE: Duration = Duration::from_secs(3600);
/// Redirect hops one download follows at most.
const MAX_REDIRECTS: usize = 5;
const CHUNK_BYTES: usize = 64 * 1024;
const SIGNED_DIGEST_SUFFIX: &str = ".signed-sha256";

/// What one GET answered.
pub enum Answer {
    /// The body.
    Body(Box<dyn Read + Send>),
    /// A redirect to this `Location`, not followed.
    Redirect(String),
}

pub enum DownloadError {
    Refused(String),
    Failed(String),
}

/// Starts HTTPS downloads; production uses ureq, tests script the answers.
pub trait Download: Send + Sync {
    /// One GET of `url`, without following a redirect.
    ///
    /// # Errors
    /// Why the request failed, without the URL.
    fn get(&self, url: &str) -> Result<Answer, DownloadError>;
}

struct Https(Network);

impl Download for Https {
    fn get(&self, url: &str) -> Result<Answer, DownloadError> {
        let agent = self.0.agent_for(url).map_err(|no_route| match no_route {
            NoRoute::Address(refused) => DownloadError::Refused(refused.to_string()),
            NoRoute::Proxy(why) => DownloadError::Failed(why),
        })?;
        let response = agent.get(url).call().map_err(|error| match error {
            ureq::Error::Other(inner) if inner.is::<AddressRefused>() => {
                DownloadError::Refused(redacted(url, &inner.to_string()))
            }
            other => DownloadError::Failed(redacted(url, &other.to_string())),
        })?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get("location")
                .ok_or("without a Location")
                .and_then(|value| crate::url_ref::location(value.as_bytes()))
                .map_err(|why| {
                    DownloadError::Failed(format!("a {} redirect {why}", response.status()))
                })?;
            return Ok(Answer::Redirect(location));
        }
        Ok(Answer::Body(Box::new(response.into_body().into_reader())))
    }
}

/// Downloads over HTTPS through the platform's certificate verifier.
#[must_use]
pub fn https(private: PrivateAddresses) -> Arc<dyn Download> {
    Arc::new(Https(network(private)))
}

/// Where a manifest came from, which its relative URLs resolve against.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Base {
    /// An `https:` URL.
    Url(String),
    /// A local directory.
    Directory(PathBuf),
}

/// One file location: fetched over HTTPS, or read locally.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Location {
    Url(String),
    Path(PathBuf),
}

fn load_failed(path: &Path, error: &std::io::Error) -> PluginError {
    PluginError::new(codes::LOAD_FAILED, format!("{}: {error}", path.display()))
}

fn fetch_failed(message: impl Into<String>) -> PluginError {
    PluginError::new(codes::FETCH_FAILED, message)
}

/// A message about `url` from a library that may repeat it, with the URL shown as [`shown_url`].
fn redacted(url: &str, message: &str) -> String {
    message.replace(url, &shown_url(url))
}

#[cfg(test)]
thread_local! {
    static HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct Transfer<'a> {
    cancel: &'a CancelToken,
}

impl Transfer<'_> {
    fn step(&self) -> Result<(), PluginError> {
        crate::heartbeat::beat_request();
        if self.cancel.is_cancelled() {
            return Err(PluginError::new(
                alpha2_host_plugins::CANCELLED,
                "the plugin load was cancelled",
            ));
        }
        Ok(())
    }

    fn read_chunk(
        &self,
        reader: &mut impl Read,
        buffer: &mut [u8],
    ) -> Result<std::io::Result<usize>, PluginError> {
        loop {
            self.step()?;
            match reader.read(buffer) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                read => return Ok(read),
            }
        }
    }

    fn read_bounded(
        &self,
        reader: impl Read,
        limit: u64,
    ) -> Result<std::io::Result<Option<Vec<u8>>>, PluginError> {
        let mut reader = reader.take(limit.saturating_add(1));
        let mut bytes = Vec::new();
        let mut buffer = vec![0; CHUNK_BYTES];
        loop {
            match self.read_chunk(&mut reader, &mut buffer)? {
                Ok(0) => return Ok(Ok((bytes.len() as u64 <= limit).then_some(bytes))),
                Ok(read) => bytes.extend_from_slice(&buffer[..read]),
                Err(error) => return Ok(Err(error)),
            }
        }
    }

    fn sha256(&self, mut reader: impl Read) -> Result<std::io::Result<String>, PluginError> {
        #[cfg(test)]
        HASHES.set(HASHES.get() + 1);
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; CHUNK_BYTES];
        loop {
            match self.read_chunk(&mut reader, &mut buffer)? {
                Ok(0) => return Ok(Ok(hex(&hasher.finalize()))),
                Ok(read) => hasher.update(&buffer[..read]),
                Err(error) => return Ok(Err(error)),
            }
        }
    }
}

/// A `file:` URL's path, percent-decoded, without the slash before a Windows drive letter.
fn file_url_path(url: &str) -> Result<PathBuf, PluginError> {
    let shown = || shown_url(url);
    let rest = url
        .strip_prefix("file://")
        .ok_or_else(|| fetch_failed(format!("{}: not a file URL", shown())))?;
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return Err(fetch_failed(format!(
            "{}: a file URL names a local absolute path",
            shown()
        )));
    }
    let mut bytes = Vec::with_capacity(path.len());
    let mut iter = path.bytes();
    while let Some(byte) = iter.next() {
        if byte == b'%' {
            let hex = [iter.next(), iter.next()];
            let digit = |b: Option<u8>| b.and_then(|b| char::from(b).to_digit(16));
            match (digit(hex[0]), digit(hex[1])) {
                (Some(high), Some(low)) => bytes.push(u8::try_from(high * 16 + low).unwrap_or(0)),
                _ => {
                    return Err(fetch_failed(format!(
                        "{}: a malformed percent escape",
                        shown()
                    )));
                }
            }
        } else {
            bytes.push(byte);
        }
    }
    let path =
        String::from_utf8(bytes).map_err(|_| fetch_failed(format!("{}: not UTF-8", shown())))?;
    let windows_drive = path.len() > 2 && path.as_bytes()[2] == b':' && cfg!(windows);
    Ok(PathBuf::from(if windows_drive {
        &path[1..]
    } else {
        &path
    }))
}

/// Where the request's manifest is: an `https:` URL, a `file:` URL or a path.
fn manifest_location(location: &str) -> Result<Location, PluginError> {
    match crate::url_ref::has_scheme(location) {
        Some("https") => Ok(Location::Url(location.to_owned())),
        Some("file") => file_url_path(location).map(Location::Path),
        // A drive letter, `C:\...`, is a path.
        Some(scheme) if scheme.len() > 1 => Err(fetch_failed(format!(
            "{}: only https: and file: URLs are fetched",
            shown_url(location)
        ))),
        _ => Ok(Location::Path(PathBuf::from(location))),
    }
}

impl Base {
    /// Where a manifest's `url` points: under the manifest's own location, or an `https:` URL.
    fn resolve(&self, url: &str) -> Result<Location, PluginError> {
        let refused = |why: String| PluginError::new(codes::LOAD_FAILED, redacted(url, &why));
        match reference(url).map_err(refused)? {
            Reference::Https(url) => Ok(Location::Url(url.to_owned())),
            Reference::Relative(path) => match self {
                Base::Url(base) => Ok(Location::Url(crate::url_ref::resolve(base, path))),
                Base::Directory(directory) => {
                    if path.contains(['?', '#']) {
                        return Err(PluginError::new(
                            codes::LOAD_FAILED,
                            format!("{}: a local path takes neither ? nor #", shown_url(url)),
                        ));
                    }
                    Ok(Location::Path(directory.join(path)))
                }
            },
        }
    }
}

fn network(private: PrivateAddresses) -> Network {
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_global(Some(DOWNLOAD_TIMEOUT))
        .timeout_resolve(Some(WAIT_TIMEOUT))
        .timeout_connect(Some(WAIT_TIMEOUT))
        .timeout_recv_response(Some(WAIT_TIMEOUT))
        .timeout_per_read(Some(WAIT_TIMEOUT))
        .tls_config(ureq::tls::TlsConfig::builder().root_certs(roots()).build());
    Network::new(
        config,
        ProxyChoice::from_environment(),
        private,
        "--plugin-private-addresses",
    )
}

/// The body at `url`, following at most [`MAX_REDIRECTS`] redirects, each target only when
/// `policy` allows its origin for a manifest from `manifest`; nothing is contacted before its
/// check.
fn open(
    download: &dyn Download,
    url: &str,
    policy: &PluginPolicy,
    manifest: Option<&Origin>,
    transfer: &Transfer<'_>,
) -> Result<Box<dyn Read + Send>, PluginError> {
    let mut current = url.to_owned();
    for _ in 0..=MAX_REDIRECTS {
        let origin = Origin::of_url(&current);
        if !origin
            .as_ref()
            .is_some_and(|origin| policy.allows_origin(origin, manifest))
        {
            return Err(policy.origin_refusal(&shown_url(&current), origin.as_ref()));
        }
        transfer.step()?;
        match download.get(&current).map_err(|error| match error {
            DownloadError::Refused(reason) => PluginError::new(
                codes::REFUSED,
                format!("{}: {}", shown_url(&current), redacted(&current, &reason)),
            ),
            DownloadError::Failed(reason) => fetch_failed(format!(
                "{}: {}",
                shown_url(&current),
                redacted(&current, &reason)
            )),
        })? {
            Answer::Body(body) => return Ok(body),
            Answer::Redirect(location) => current = crate::url_ref::resolve(&current, &location),
        }
    }
    Err(fetch_failed(format!(
        "{}: more than {MAX_REDIRECTS} redirects",
        shown_url(url)
    )))
}

/// The manifest at `location` (an `https:` URL, a `file:` URL or a path), checked against
/// `sha256`, and the base its relative URLs resolve against: the requested URL, also after a
/// redirect.
///
/// # Errors
/// `PLUGIN_REFUSED` when `policy` refuses the location, checked before anything is read or
/// contacted; `PLUGIN_FETCH_FAILED` when it cannot be read, is not a regular file or is longer than
/// `MAX_MANIFEST_BYTES`; `PLUGIN_HASH_MISMATCH` when its hash differs; `CANCELLED` once `cancel`
/// is set.
pub fn manifest(
    location: &str,
    sha256: &str,
    download: &dyn Download,
    policy: &PluginPolicy,
    cancel: &CancelToken,
) -> Result<(String, Base), PluginError> {
    let transfer = Transfer { cancel };
    let limit = MAX_MANIFEST_BYTES as u64;
    let too_long = |what: &str| fetch_failed(format!("{what}: longer than {limit} bytes"));
    let (bytes, base) = match manifest_location(location)? {
        Location::Url(url) => {
            let origin = policy.check_manifest_url(&url)?;
            let body = open(download, &url, policy, Some(&origin), &transfer)?;
            let bytes = transfer
                .read_bounded(body, limit)?
                .map_err(|error| fetch_failed(format!("{}: {error}", shown_url(&url))))?
                .ok_or_else(|| too_long(&shown_url(&url)))?;
            (bytes, Base::Url(url))
        }
        Location::Path(path) => {
            let canonical = policy.check_manifest_path(&path)?;
            let failed =
                |error: std::io::Error| fetch_failed(format!("{}: {error}", path.display()));
            let file = open_regular(&canonical).map_err(failed)?;
            let bytes = transfer
                .read_bounded(file, limit)?
                .map_err(failed)?
                .ok_or_else(|| too_long(&path.display().to_string()))?;
            let directory = canonical
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            (bytes, Base::Directory(directory))
        }
    };
    let found = sha256_hex(&bytes);
    if found != sha256.to_ascii_lowercase() {
        return Err(PluginError::new(
            codes::HASH_MISMATCH,
            format!(
                "the manifest at {} does not match the SHA-256 the request pins",
                shown_url(location)
            ),
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| fetch_failed("the manifest is not UTF-8"))?;
    Ok((text, base))
}

/// Where downloaded plugin files are kept: `ALPHA2_PLUGIN_CACHE` (relative to the working
/// directory), else `plugins` under the host's cache directory; `None` without either.
#[must_use]
pub fn cache_directory() -> Option<PathBuf> {
    cache_directory_from(|name| std::env::var_os(name))
}

fn cache_directory_from(variable: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    match variable("ALPHA2_PLUGIN_CACHE").filter(|value| !value.is_empty()) {
        Some(directory) => std::path::absolute(PathBuf::from(directory)).ok(),
        None => alpha2_os::host_cache_directory_from(variable).map(|cache| cache.join("plugins")),
    }
}

/// The cache size past which files are evicted: `ALPHA2_PLUGIN_CACHE_QUOTA` in bytes, 4 GiB when
/// unset or unreadable.
fn cache_quota() -> u64 {
    std::env::var("ALPHA2_PLUGIN_CACHE_QUOTA")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(DEFAULT_CACHE_QUOTA)
}

/// Whether `file` holds the `size` bytes with the pinned `sha256`.
fn holds(
    path: &Path,
    sha256: &str,
    size: u64,
    transfer: &Transfer<'_>,
) -> Result<bool, PluginError> {
    let known = VerifiedFiles::global();
    if known.length(path, sha256) == Some(size) {
        return Ok(true);
    }
    let stamp = HashStamp::of(path);
    let Ok(file) = open_regular(path) else {
        return Ok(false);
    };
    if file
        .metadata()
        .map_or(true, |metadata| metadata.len() != size)
    {
        return Ok(false);
    }
    let found = transfer.sha256(file.take(size.saturating_add(1)))?;
    let holds = found.is_ok_and(|found| found == sha256);
    if holds {
        known.record(path, sha256, stamp);
    }
    Ok(holds)
}

fn hex(digest: &[u8]) -> String {
    digest.iter().fold(String::new(), |mut hex, byte| {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
        hex
    })
}

const LAST_USE_STEP: Duration = Duration::from_mins(30);

fn touch(file: &Path) {
    let now = SystemTime::now();
    let lately = std::fs::metadata(file)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|used| {
            now.duration_since(used)
                .is_ok_and(|age| age < LAST_USE_STEP)
        });
    if !lately && let Ok(file) = std::fs::OpenOptions::new().write(true).open(file) {
        let _ = file.set_modified(now);
    }
}

fn touch_native_copy(file: &Path) {
    let digest = signed_digest_path(file);
    touch(if digest.exists() { &digest } else { file });
}

fn native_copies(directory: &Path) -> PathBuf {
    directory.join("native")
}

/// Where the plugin cache `directory` keeps compiled wasm modules.
pub fn compiled_modules(directory: &Path) -> PathBuf {
    directory.join("compiled")
}

struct Kept {
    used: SystemTime,
    bytes: u64,
    in_removal_order: Vec<PathBuf>,
}

fn kept_in(directory: &Path) -> Vec<Kept> {
    let mut kept: HashMap<String, Kept> = HashMap::new();
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        let path = entry.path();
        let (Some(name), Ok(metadata)) = (own_name(&path), entry.metadata()) else {
            continue;
        };
        let Some(modified) = metadata
            .is_file()
            .then(|| metadata.modified().ok())
            .flatten()
        else {
            continue;
        };
        let library = name.strip_suffix(SIGNED_DIGEST_SUFFIX);
        let group = kept
            .entry(library.unwrap_or(name).to_owned())
            .or_insert(Kept {
                used: modified,
                bytes: 0,
                in_removal_order: Vec::new(),
            });
        group.used = group.used.max(modified);
        group.bytes = group.bytes.saturating_add(metadata.len());
        if library.is_some() {
            group.in_removal_order.push(path);
        } else {
            group.in_removal_order.insert(0, path);
        }
    }
    kept.into_values().collect()
}

fn evict(directory: &Path, quota: u64, now: SystemTime) {
    let directories = [
        directory.to_owned(),
        compiled_modules(directory),
        native_copies(directory),
    ];
    for directory in &directories {
        PartialFile::sweep(directory, EVICTION_GRACE, now);
    }
    let mut kept = directories
        .iter()
        .flat_map(|directory| kept_in(directory))
        .collect::<Vec<_>>();
    let mut total = kept
        .iter()
        .fold(0_u64, |total, kept| total.saturating_add(kept.bytes));
    kept.sort_by(|a, b| (a.used, &a.in_removal_order).cmp(&(b.used, &b.in_removal_order)));
    for group in kept {
        if total <= quota {
            break;
        }
        let recent = now
            .duration_since(group.used)
            .map_or(true, |age| age < EVICTION_GRACE);
        if !recent
            && group
                .in_removal_order
                .iter()
                .all(|path| std::fs::remove_file(path).is_ok())
        {
            total = total.saturating_sub(group.bytes);
        }
    }
}

/// Fetches a manifest's files: local ones are read in place, `https:` ones downloaded once into
/// the cache under their hash.
pub struct Fetcher {
    base: Base,
    /// The manifest's origin; `None` for a local manifest.
    origin: Option<Origin>,
    cache: Option<PathBuf>,
    quota: u64,
    download: Arc<dyn Download>,
    policy: &'static PluginPolicy,
    cancel: CancelToken,
}

impl Fetcher {
    /// Resolves relative URLs against `base`, fetches from origins `policy` allows and keeps
    /// downloads in `cache`, made private.
    #[must_use]
    pub fn new(
        base: Base,
        cache: Option<PathBuf>,
        download: Arc<dyn Download>,
        policy: &'static PluginPolicy,
    ) -> Self {
        let origin = match &base {
            Base::Url(url) => Origin::of_url(url),
            Base::Directory(_) => None,
        };
        Self {
            base,
            origin,
            cache,
            quota: cache_quota(),
            download,
            policy,
            cancel: CancelToken::default(),
        }
    }

    const fn transfer(&self) -> Transfer<'_> {
        Transfer {
            cancel: &self.cancel,
        }
    }

    /// Stops a download once `cancel` is set.
    #[must_use]
    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = cancel;
        self
    }

    /// The cache directory, created or checked private.
    fn private_cache(&self) -> Result<&Path, PluginError> {
        let cache = self.cache.as_deref().ok_or_else(|| {
            fetch_failed(
                "no cache directory for downloaded plugin files: set ALPHA2_PLUGIN_CACHE to a \
                 directory only this user can write",
            )
        })?;
        alpha2_os::create_private_directory(cache).map_err(|error| {
            fetch_failed(format!(
                "{}: {error}; set ALPHA2_PLUGIN_CACHE to a directory only this user can write",
                cache.display()
            ))
        })?;
        Ok(cache)
    }

    /// Keeps the cache under its quota.
    pub fn evict(&self) {
        if let Some(cache) = &self.cache {
            evict(cache, self.quota, SystemTime::now());
        }
    }

    fn cached(&self, url: &str, sha256: &str, size: u64) -> Result<PathBuf, PluginError> {
        let cache = self.private_cache()?;
        // The extension stays: Windows appends `.dll` to a library name without one.
        let file = cache.join(url_extension(url).map_or_else(
            || sha256.to_owned(),
            |extension| format!("{sha256}.{extension}"),
        ));
        touch(&file);
        if holds(&file, sha256, size, &self.transfer())? {
            return Ok(file);
        }
        let mut partial = PartialFile::create(cache, sha256)
            .map_err(|error| fetch_failed(format!("{}: {error}", cache.display())))?;
        self.download_into(url, &mut partial, sha256, size)?;
        if let Err(error) = partial.publish(&file)
            && !holds(&file, sha256, size, &self.transfer())?
        {
            return Err(fetch_failed(format!("{}: {error}", file.display())));
        }
        self.evict();
        Ok(file)
    }

    fn download_into(
        &self,
        url: &str,
        partial: &mut PartialFile,
        sha256: &str,
        size: u64,
    ) -> Result<(), PluginError> {
        let failed =
            |error: String| fetch_failed(format!("{}: {}", shown_url(url), redacted(url, &error)));
        let mismatch = || {
            PluginError::new(
                codes::HASH_MISMATCH,
                format!(
                    "{} does not match the length and SHA-256 the manifest pins",
                    shown_url(url)
                ),
            )
        };
        let transfer = self.transfer();
        let mut body = open(
            &*self.download,
            url,
            self.policy,
            self.origin.as_ref(),
            &transfer,
        )?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; CHUNK_BYTES];
        let mut received = 0_u64;
        loop {
            let n = match transfer.read_chunk(&mut body, &mut buffer)? {
                Ok(0) => break,
                Ok(n) => n,
                Err(error) => return Err(failed(error.to_string())),
            };
            received += n as u64;
            if received > size {
                return Err(mismatch());
            }
            hasher.update(&buffer[..n]);
            partial
                .write_all(&buffer[..n])
                .map_err(|error| fetch_failed(format!("{}: {error}", partial.path().display())))?;
        }
        if received != size || hex(&hasher.finalize()) != sha256 {
            return Err(mismatch());
        }
        Ok(())
    }

    fn permitted(&self, url: &str) -> Result<Location, PluginError> {
        Ok(match self.base.resolve(url)? {
            Location::Path(path) => {
                let canonical = std::fs::canonicalize(&path)
                    .map_err(|error| fetch_failed(format!("{}: {error}", path.display())))?;
                if let Base::Directory(directory) = &self.base {
                    let base_dir =
                        std::fs::canonicalize(directory).unwrap_or_else(|_| directory.clone());
                    if !canonical.starts_with(&base_dir) {
                        return Err(PluginError::new(
                            codes::REFUSED,
                            format!(
                                "{}: resolves outside the manifest's directory",
                                shown_url(url)
                            ),
                        ));
                    }
                }
                if let crate::plugin_policy::Root::Dir(root) = &self.policy.root
                    && !canonical.starts_with(root)
                {
                    return Err(PluginError::new(
                        codes::REFUSED,
                        format!(
                            "{url}: resolves outside the directory this host was started with in \
                             --plugin-root"
                        ),
                    ));
                }
                Location::Path(canonical)
            }
            Location::Url(url) => {
                let origin = Origin::of_url(&url);
                if !origin
                    .as_ref()
                    .is_some_and(|origin| self.policy.allows_origin(origin, self.origin.as_ref()))
                {
                    return Err(self
                        .policy
                        .origin_refusal(&shown_url(&url), origin.as_ref()));
                }
                Location::Url(url)
            }
        })
    }

    fn native_directory(&self) -> Result<PathBuf, PluginError> {
        let failed = |why: String| PluginError::new(codes::LOAD_FAILED, why);
        let directory = native_copies(
            self.private_cache()
                .map_err(|error| failed(error.message))?,
        );
        alpha2_os::create_private_directory(&directory)
            .map_err(|error| failed(format!("{}: {error}", directory.display())))?;
        Ok(directory)
    }
}

impl Fetch for Fetcher {
    fn fetch(&mut self, url: &str, sha256: &str, bytes: u64) -> Result<Fetched, PluginError> {
        let path = match self.permitted(url)? {
            Location::Path(path) => path,
            Location::Url(url) => self.cached(&url, sha256, bytes)?,
        };
        Ok(Fetched { path })
    }

    fn native_copy(&mut self, url: &str, sha256: &str) -> Option<PathBuf> {
        let extension = match self.permitted(url).ok()? {
            Location::Path(path) => extension(&path),
            Location::Url(url) => url_extension(&url),
        };
        let directory = self.native_directory().ok()?;
        let file = native_file(&directory, sha256, extension.as_deref());
        VerifiedFiles::global().length(&file, sha256)?;
        touch_native_copy(&file);
        Some(file)
    }

    fn step(&mut self) -> Result<(), PluginError> {
        self.transfer().step()
    }

    /// Loads from `<cache>/native/<sha256>.<extension>`, written from the checked bytes. An existing
    /// copy is never opened for writing: Windows refuses that while another host has it loaded, and
    /// a mapped file must not change.
    fn prepare_native(
        &mut self,
        verified: &Path,
        bytes: &[u8],
        sha256: &str,
    ) -> Result<PathBuf, PluginError> {
        let directory = self.native_directory()?;
        let file = native_file(&directory, sha256, extension(verified).as_deref());
        let size = bytes.len() as u64;
        if usable_native_copy(&file, sha256, size, &self.transfer())? {
            touch_native_copy(&file);
            return Ok(file);
        }
        let partial = write_native_copy(&file, bytes, sha256, &self.transfer())?;
        if let Err(error) = partial.publish(&file)
            && !usable_native_copy(&file, sha256, size, &self.transfer())?
        {
            return Err(load_failed(&file, &error));
        }
        self.evict();
        Ok(file)
    }
}

fn extension(file: &Path) -> Option<String> {
    file.extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| extension.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .map(str::to_owned)
}

fn url_extension(url: &str) -> Option<String> {
    let name = url.rsplit('/').next().unwrap_or_default();
    extension(Path::new(name.split(['?', '#']).next().unwrap_or_default()))
}

fn native_file(directory: &Path, sha256: &str, extension: Option<&str>) -> PathBuf {
    let extension = extension.unwrap_or(std::env::consts::DLL_EXTENSION);
    directory.join(format!("{sha256}.{extension}"))
}

fn signed_digest_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(SIGNED_DIGEST_SUFFIX);
    PathBuf::from(name)
}

fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_file())
}

fn verify_signed_digest(file: &Path, transfer: &Transfer<'_>) -> Result<bool, PluginError> {
    let sidecar = signed_digest_path(file);
    if !is_regular_file(file) || !is_regular_file(&sidecar) {
        return Ok(false);
    }
    let (Ok(expected), Ok(file)) = (std::fs::read_to_string(&sidecar), open_regular(file)) else {
        return Ok(false);
    };
    let expected = expected.trim();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(false);
    }
    Ok(transfer
        .sha256(file)?
        .is_ok_and(|actual| actual == expected))
}

fn write_signed_digest(
    file: &Path,
    signed: &Path,
    transfer: &Transfer<'_>,
) -> Result<(), PluginError> {
    let unread = |error: std::io::Error| load_failed(signed, &error);
    let digest = transfer
        .sha256(open_regular(signed).map_err(unread)?)?
        .map_err(unread)?;
    let sidecar = signed_digest_path(file);
    let mut partial = partial_beside(&sidecar)?;
    partial
        .write_all(digest.as_bytes())
        .and_then(|()| partial.publish(&sidecar))
        .map_err(|error| load_failed(&sidecar, &error))
}

/// Whether the copy at `file` may load: it holds the pinned bytes, or on macOS, where signing
/// changes them, its signed SHA-256 sidecar and ad hoc signature verify.
fn usable_native_copy(
    file: &Path,
    sha256: &str,
    size: u64,
    transfer: &Transfer<'_>,
) -> Result<bool, PluginError> {
    if !is_regular_file(file) {
        return Ok(false);
    }
    if cfg!(target_os = "macos") {
        let known = VerifiedFiles::global();
        if known.length(file, sha256).is_some() {
            return Ok(true);
        }
        let stamp = HashStamp::of(file);
        let usable = verify_signed_digest(file, transfer)?
            && std::process::Command::new("/usr/bin/codesign")
                .arg("--verify")
                .arg(file)
                .status()
                .is_ok_and(|status| status.success());
        if usable {
            known.record(file, sha256, stamp);
        }
        Ok(usable)
    } else {
        holds(file, sha256, size, transfer)
    }
}

fn partial_beside(file: &Path) -> Result<PartialFile, PluginError> {
    let directory = file.parent().unwrap_or_else(|| Path::new("."));
    let stem = file.file_name().unwrap_or_default().to_string_lossy();
    PartialFile::create(directory, &stem).map_err(|error| load_failed(file, &error))
}

/// Writes `bytes` to a new file beside `file`; on macOS also signs it ad hoc with `sha256` as its
/// identifier and records the signed binary's digest beside `file`.
fn write_native_copy(
    file: &Path,
    bytes: &[u8],
    sha256: &str,
    transfer: &Transfer<'_>,
) -> Result<PartialFile, PluginError> {
    let mut partial = partial_beside(file)?;
    partial
        .write_all(bytes)
        .and_then(|()| partial.close())
        .map_err(|error| load_failed(partial.path(), &error))?;
    if cfg!(target_os = "macos") {
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--identifier", sha256])
            .arg(partial.path())
            .status()
            .map_err(|error| load_failed(Path::new("codesign"), &error))?;
        if !status.success() {
            return Err(PluginError::new(
                codes::LOAD_FAILED,
                format!("codesign failed for {}", partial.path().display()),
            ));
        }
        write_signed_digest(file, partial.path(), transfer)?;
    }
    Ok(partial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A directory removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "alpha2-plugin-fetch-{name}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    use crate::plugin_policy::DEFAULT_POLICY;
    use std::sync::Mutex;

    /// Answers each URL with fixed bytes, or a redirect when they start with `->`, and records
    /// every URL it was asked for.
    #[derive(Default)]
    struct Scripted {
        answers: HashMap<String, Vec<u8>>,
        asked: Mutex<Vec<String>>,
    }

    impl Scripted {
        fn new(answers: &[(&str, &[u8])]) -> Self {
            Self {
                answers: answers
                    .iter()
                    .map(|(url, body)| ((*url).to_owned(), body.to_vec()))
                    .collect(),
                asked: Mutex::default(),
            }
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().expect("asked").clone()
        }
    }

    impl Download for Scripted {
        fn get(&self, url: &str) -> Result<Answer, DownloadError> {
            self.asked.lock().expect("asked").push(url.to_owned());
            let body = self
                .answers
                .get(url)
                .ok_or_else(|| DownloadError::Failed("404 Not Found".to_owned()))?
                .clone();
            Ok(match body.strip_prefix(b"->") {
                Some(location) => {
                    Answer::Redirect(String::from_utf8(location.to_vec()).expect("utf-8"))
                }
                None => Answer::Body(Box::new(std::io::Cursor::new(body))),
            })
        }
    }

    fn manifest(
        location: &str,
        sha256: &str,
        download: &dyn Download,
        policy: &PluginPolicy,
    ) -> Result<(String, Base), PluginError> {
        super::manifest(location, sha256, download, policy, &CancelToken::default())
    }

    const URL: &str = "https://example.com/p/a.wasm";
    const MANIFEST: &str = "https://example.com/p/manifest.json";

    fn manifest_policy() -> &'static PluginPolicy {
        policy(&[("--plugin-origins", "manifest")])
    }

    fn fetcher(cache: &Path, body: &[u8]) -> Fetcher {
        Fetcher::new(
            Base::Url(MANIFEST.to_owned()),
            Some(cache.to_path_buf()),
            Arc::new(Scripted::new(&[(URL, body)])),
            manifest_policy(),
        )
    }

    fn policy(flags: &[(&str, &str)]) -> &'static PluginPolicy {
        let mut policy = PluginPolicy::DEFAULT;
        for (flag, value) in flags {
            match *flag {
                "--plugin-origins" => policy.set_origins(value),
                "--plugin-root" => policy.set_root(value),
                "--plugin-private-addresses" => policy.set_private_addresses(value),
                _ => policy.set_mode(value),
            }
            .expect("flag");
        }
        Box::leak(Box::new(policy))
    }

    fn names(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .map(|entries| {
                entries
                    .filter_map(|entry| Some(entry.ok()?.file_name().to_str()?.to_owned()))
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn a_download_is_cached_under_its_hash_once_its_bytes_match() {
        let cache = Scratch::new("hit");
        let body = b"module bytes";
        let pinned = sha256_hex(body);
        let fetched = fetcher(&cache.0, body)
            .fetch("a.wasm", &pinned, body.len() as u64)
            .expect("fetched");
        assert_eq!(fetched.path, cache.0.join(format!("{pinned}.wasm")));
        assert_eq!(names(&cache.0), [format!("{pinned}.wasm")]);
        // A hit needs no download.
        let again = fetcher(&cache.0, b"")
            .fetch("a.wasm", &pinned, body.len() as u64)
            .expect("hit");
        assert_eq!(again.path, fetched.path);
    }

    #[test]
    fn a_body_longer_than_pinned_or_with_another_digest_leaves_nothing() {
        let body = b"module bytes";
        let pinned = sha256_hex(body);
        for (served, size) in [
            (b"module bytes and more".as_slice(), body.len() as u64),
            (b"module_bytes".as_slice(), body.len() as u64),
            (b"module".as_slice(), body.len() as u64),
        ] {
            let cache = Scratch::new("mismatch");
            let error = fetcher(&cache.0, served)
                .fetch("a.wasm", &pinned, size)
                .expect_err("mismatch");
            assert_eq!(error.code, codes::HASH_MISMATCH);
            assert_eq!(
                error.message,
                format!("{URL} does not match the length and SHA-256 the manifest pins")
            );
            assert_eq!(names(&cache.0), Vec::<String>::new());
        }
    }

    #[test]
    fn a_body_that_never_ends_stops_past_the_pinned_length() {
        struct Endless;
        impl Download for Endless {
            fn get(&self, _: &str) -> Result<Answer, DownloadError> {
                Ok(Answer::Body(Box::new(std::io::repeat(7))))
            }
        }
        let cache = Scratch::new("endless");
        let mut fetcher = Fetcher::new(
            Base::Url(MANIFEST.to_owned()),
            Some(cache.0.clone()),
            Arc::new(Endless),
            manifest_policy(),
        );
        let error = fetcher
            .fetch("a.wasm", &"0".repeat(64), 1 << 20)
            .expect_err("mismatch");
        assert_eq!(error.code, codes::HASH_MISMATCH);
        assert_eq!(names(&cache.0), Vec::<String>::new());
    }

    struct CancelledInItsThirdRead(CancelToken);

    impl Download for CancelledInItsThirdRead {
        fn get(&self, _: &str) -> Result<Answer, DownloadError> {
            struct Body(CancelToken, usize);
            impl Read for Body {
                fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                    self.1 += 1;
                    assert!(self.1 <= 3, "read again after the cancel");
                    if self.1 == 3 {
                        self.0.cancel();
                    }
                    buffer[0] = 7;
                    Ok(1)
                }
            }
            Ok(Answer::Body(Box::new(Body(self.0.clone(), 0))))
        }
    }

    #[test]
    fn a_slow_body_stops_on_the_cancel() {
        let cache = Scratch::new("cancel");
        let cancel = CancelToken::default();
        let mut fetcher = Fetcher::new(
            Base::Url(MANIFEST.to_owned()),
            Some(cache.0.clone()),
            Arc::new(CancelledInItsThirdRead(cancel.clone())),
            manifest_policy(),
        )
        .with_cancel(cancel);
        let error = fetcher
            .fetch("a.wasm", &"0".repeat(64), 256 << 20)
            .expect_err("cancelled");
        assert_eq!(error.code, alpha2_host_plugins::CANCELLED, "{error}");
        assert_eq!(names(&cache.0), Vec::<String>::new());
    }

    #[test]
    fn a_slow_manifest_stops_on_the_cancel() {
        let cancel = CancelToken::default();
        let error = super::manifest(
            MANIFEST,
            &"0".repeat(64),
            &CancelledInItsThirdRead(cancel.clone()),
            manifest_policy(),
            &cancel,
        )
        .expect_err("cancelled");
        assert_eq!(error.code, alpha2_host_plugins::CANCELLED, "{error}");
    }

    #[test]
    fn a_cancelled_load_hashes_no_cached_file() {
        let cache = Scratch::new("cancelled-hash");
        let pinned = sha256_hex(b"x");
        fetcher(&cache.0, b"x")
            .fetch("a.wasm", &pinned, 1)
            .expect("fetched");
        let cancel = CancelToken::default();
        cancel.cancel();
        let error = fetcher(&cache.0, b"")
            .with_cancel(cancel)
            .fetch("a.wasm", &pinned, 1)
            .expect_err("cancelled");
        assert_eq!(error.code, alpha2_host_plugins::CANCELLED, "{error}");
    }

    #[test]
    fn a_partial_another_host_with_this_process_id_writes_is_left_alone() {
        let cache = Scratch::new("same-process-id");
        alpha2_os::create_private_directory(&cache.0).expect("dir");
        let pinned = sha256_hex(b"x");
        let theirs = (0..64)
            .map(|number| {
                cache
                    .0
                    .join(format!("{pinned}.{}.{number}.partial", std::process::id()))
            })
            .collect::<Vec<_>>();
        for partial in &theirs {
            std::fs::write(partial, b"").expect("write");
        }
        fetcher(&cache.0, b"x")
            .fetch("a.wasm", &pinned, 1)
            .expect("fetched");
        assert!(theirs.iter().all(|partial| partial.exists()));
    }

    fn made(digit: &str, suffix: &str) -> String {
        digit.repeat(64) + suffix
    }

    fn write_aged(path: &Path, bytes: usize, age: Duration, now: SystemTime) {
        std::fs::write(path, vec![0_u8; bytes]).expect("file");
        File::options()
            .write(true)
            .open(path)
            .and_then(|file| file.set_modified(now - age))
            .expect("mtime");
    }

    const HOUR: Duration = Duration::from_hours(1);

    #[test]
    fn leftover_partials_are_swept_after_an_hour() {
        let cache = Scratch::new("sweep");
        std::fs::create_dir_all(&cache.0).expect("dir");
        let now = SystemTime::now();
        let old = made("a", ".1.partial");
        let young = made("b", ".2.partial");
        let whole = made("c", ".wasm");
        for (name, minutes) in [
            (old.as_str(), 61),
            (&young, 59),
            (&whole, 61),
            ("work.partial", 61),
        ] {
            write_aged(&cache.0.join(name), 1, Duration::from_mins(minutes), now);
        }
        evict(&cache.0, 1000, now);
        assert_eq!(names(&cache.0), [&young, &whole, "work.partial"]);
    }

    #[test]
    fn two_threads_fetching_one_pin_both_succeed_and_leave_one_file() {
        let cache = Scratch::new("race");
        let body = vec![3_u8; 3 * CHUNK_BYTES + 5];
        let pinned = sha256_hex(&body);
        std::thread::scope(|scope| {
            let runs: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        fetcher(&cache.0, &body).fetch("a.wasm", &pinned, body.len() as u64)
                    })
                })
                .collect();
            for run in runs {
                run.join().expect("thread").expect("fetched");
            }
        });
        assert_eq!(names(&cache.0), [format!("{pinned}.wasm")]);
    }

    #[test]
    fn the_cache_lives_under_the_named_or_home_cache_and_never_in_temp() {
        // Absolute on the platform, so neither directory is resolved against the working one.
        const PLUGINS: &str = if cfg!(windows) {
            r"C:\srv\plugins"
        } else {
            "/srv/plugins"
        };
        const HOST: &str = if cfg!(windows) {
            r"C:\srv\alpha2"
        } else {
            "/srv/alpha2"
        };
        let environment = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            }
        };
        assert_eq!(cache_directory_from(environment(&[])), None);
        assert_eq!(
            cache_directory_from(environment(&[("ALPHA2_PLUGIN_CACHE", PLUGINS)])),
            Some(PathBuf::from(PLUGINS))
        );
        assert_eq!(
            cache_directory_from(environment(&[("ALPHA2_HOST_CACHE_DIR", HOST)])),
            Some(Path::new(HOST).join("plugins"))
        );
        if cfg!(target_os = "linux") {
            assert_eq!(
                cache_directory_from(environment(&[("XDG_CACHE_HOME", "relative")])),
                None
            );
            assert_eq!(
                cache_directory_from(environment(&[("HOME", "/home/a")])),
                Some(PathBuf::from("/home/a/.cache/alpha2/plugins"))
            );
        }
    }

    #[test]
    fn a_download_without_a_cache_directory_names_the_variable() {
        let mut fetcher = Fetcher::new(
            Base::Url(MANIFEST.to_owned()),
            None,
            Arc::new(Scripted::default()),
            manifest_policy(),
        );
        let error = fetcher
            .fetch("a.wasm", &"0".repeat(64), 1)
            .expect_err("no cache");
        assert_eq!(error.code, codes::FETCH_FAILED);
        assert!(error.message.contains("ALPHA2_PLUGIN_CACHE"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_cache_others_can_write_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let cache = Scratch::new("shared");
        std::fs::create_dir_all(&cache.0).expect("dir");
        std::fs::set_permissions(&cache.0, std::fs::Permissions::from_mode(0o777)).expect("chmod");
        let error = fetcher(&cache.0, b"x")
            .fetch("a.wasm", &sha256_hex(b"x"), 1)
            .expect_err("refused");
        assert_eq!(error.code, codes::FETCH_FAILED);
        assert!(error.message.contains("ALPHA2_PLUGIN_CACHE"), "{error}");
        assert_eq!(names(&cache.0), Vec::<String>::new());
        let fresh = Scratch::new("fresh");
        fetcher(&fresh.0, b"x")
            .fetch("a.wasm", &sha256_hex(b"x"), 1)
            .expect("fetched");
        let mode = std::fs::metadata(&fresh.0)
            .expect("dir")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn a_manifest_that_is_not_a_regular_file_is_refused_at_once() {
        let any_root = policy(&[("--plugin-root", "any")]);
        let scratch = Scratch::new("manifest-pipe");
        std::fs::create_dir_all(&scratch.0).expect("dir");
        let pipe = scratch.0.join("manifest.json");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.is_ok_and(|status| status.success()));
        for path in [Path::new("/dev/zero"), &pipe] {
            let error = manifest(
                path.to_str().expect("utf-8"),
                &"0".repeat(64),
                &*https(PrivateAddresses::Refuse),
                any_root,
            )
            .expect_err("refused");
            assert_eq!(error.code, codes::FETCH_FAILED);
            assert!(error.message.contains("not a regular file"), "{error}");
        }
    }

    #[test]
    fn a_manifest_longer_than_the_bound_is_refused() {
        let long = vec![b' '; MAX_MANIFEST_BYTES + 1];
        let download = Scripted::new(&[(MANIFEST, &long)]);
        let error =
            manifest(MANIFEST, &"0".repeat(64), &download, manifest_policy()).expect_err("refused");
        assert_eq!(error.code, codes::FETCH_FAILED);
        assert!(error.message.contains("longer than"), "{error}");
    }

    #[test]
    fn eviction_removes_the_oldest_files_and_keeps_recent_ones() {
        let cache = Scratch::new("evict");
        std::fs::create_dir_all(&cache.0).expect("dir");
        let now = SystemTime::now();
        let [oldest, old, newer, recent] = ["d", "c", "b", "a"].map(|digit| made(digit, ".wasm"));
        for (name, age) in [
            (&oldest, 5 * HOUR),
            (&old, 3 * HOUR),
            (&newer, 2 * HOUR),
            (&recent, HOUR / 60),
        ] {
            write_aged(&cache.0.join(name), 100, age, now);
        }
        evict(&cache.0, 250, now);
        assert_eq!(names(&cache.0), [&*recent, &newer]);
        // Only recent files are left over the quota: they stay.
        evict(&cache.0, 50, now);
        assert_eq!(names(&cache.0), [&*recent]);
    }

    #[test]
    fn eviction_neither_removes_nor_counts_what_the_cache_did_not_make() {
        let cache = Scratch::new("evict-foreign");
        let now = SystemTime::now();
        let foreign = [
            "model.onnx".to_owned(),
            "notes.txt".to_owned(),
            "work.partial".to_owned(),
            made("a", "-notes.txt"),
            made("A", ".wasm"),
        ];
        let directory = made("b", "");
        std::fs::create_dir_all(cache.0.join(&directory)).expect("dir");
        for name in &foreign {
            write_aged(&cache.0.join(name), 100, 5 * HOUR, now);
        }
        let own = [made("c", ""), made("d", ".wasm")];
        for name in &own {
            write_aged(&cache.0.join(name), 100, 5 * HOUR, now);
        }
        evict(&cache.0, 200, now);
        assert_eq!(names(&cache.0).len(), foreign.len() + 1 + own.len());
        evict(&cache.0, 50, now);
        let mut left = [&foreign[..], &[directory]].concat();
        left.sort();
        assert_eq!(names(&cache.0), left);
    }

    #[test]
    fn eviction_removes_the_native_copies_used_longest_ago_with_their_digests() {
        let cache = Scratch::new("evict-native");
        let native = cache.0.join("native");
        let now = SystemTime::now();
        let bytes = b"library";
        let pinned = sha256_hex(bytes);
        let mut fetcher = fetcher(&cache.0, bytes);
        let used = fetcher
            .prepare_native(Path::new("a.so"), bytes, &pinned)
            .expect("prepared");
        let used_bytes: u64 = std::fs::read_dir(&native)
            .expect("native copies")
            .map(|entry| {
                entry
                    .and_then(|entry| entry.metadata())
                    .expect("a file")
                    .len()
            })
            .sum();
        let plain = made("a", ".so");
        let signed = made("b", ".dylib");
        let signed_digest = made("b", ".dylib.signed-sha256");
        let signed_lately = made("c", ".dylib");
        let its_digest = made("c", ".dylib.signed-sha256");
        for (name, age) in [
            (&plain, 5 * HOUR),
            (&signed, 9 * HOUR),
            (&signed_digest, 4 * HOUR),
            (&signed_lately, 9 * HOUR),
            (&its_digest, HOUR / 2),
        ] {
            write_aged(&native.join(name), 100, age, now);
        }
        let download = made("d", ".wasm");
        write_aged(&cache.0.join(&download), 100, 3 * HOUR, now);
        let has = |path: &str| native.join(path).exists();
        evict(&cache.0, 500 + used_bytes, now);
        assert!(!has(&plain) && has(&signed) && has(&signed_digest));
        evict(&cache.0, 400 + used_bytes, now);
        assert!(!has(&signed) && !has(&signed_digest));
        assert!(cache.0.join(&download).exists());
        evict(&cache.0, 0, now);
        assert!(!cache.0.join(&download).exists());
        assert!(has(&signed_lately) && has(&its_digest) && used.exists());
    }

    #[test]
    fn a_native_copy_is_as_old_as_its_last_use() {
        let cache = Scratch::new("native-use");
        let bytes = b"library";
        let pinned = sha256_hex(bytes);
        let mut fetcher = fetcher(&cache.0, bytes);
        let mut prepared = || {
            fetcher
                .prepare_native(Path::new("a.so"), bytes, &pinned)
                .expect("prepared")
        };
        let copy = prepared();
        let digest = signed_digest_path(&copy);
        let timed = if digest.exists() { digest } else { copy };
        let now = SystemTime::now();
        File::options()
            .write(true)
            .open(&timed)
            .and_then(|file| file.set_modified(now - 5 * HOUR))
            .expect("mtime");
        prepared();
        let used = std::fs::metadata(&timed)
            .and_then(|metadata| metadata.modified())
            .expect("mtime");
        assert!(used > now - HOUR);
        evict(&cache.0, 0, now);
        assert!(timed.exists());
    }

    /// Writes `bytes` with a later time than any write before, however coarse the file system's.
    fn rewrite_later(path: &Path, bytes: &[u8]) {
        std::fs::write(path, bytes).expect("write");
        let file = std::fs::File::options().write(true).open(path);
        let later = SystemTime::now() + Duration::from_secs(5);
        file.and_then(|file| file.set_modified(later))
            .expect("modified");
    }

    #[test]
    fn a_cached_file_is_hashed_once_while_it_does_not_change() {
        let cache = Scratch::new("hashed-once");
        let body = b"one".to_vec();
        let pinned = sha256_hex(&body);
        let fetched = || {
            fetcher(&cache.0, &body)
                .fetch("a.wasm", &pinned, body.len() as u64)
                .expect("fetched")
                .path
        };
        let file = fetched();
        let before = HASHES.get();
        for _ in 0..8 {
            assert_eq!(fetched(), file);
        }
        let hashes = HASHES.get() - before;
        assert!(
            (1..=2).contains(&hashes),
            "{hashes} hashes: one, and one more once the file is old enough to trust its times"
        );
        rewrite_later(&file, b"two");
        assert_eq!(std::fs::read(fetched()).expect("read"), body);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_prepared_library_is_known_until_it_changes() {
        let cache = Scratch::new("native-known");
        let bytes = b"library";
        let pinned = sha256_hex(bytes);
        let mut fetcher = fetcher(&cache.0, bytes);
        assert_eq!(fetcher.native_copy("a.so", &pinned), None);
        for _ in 0..2 {
            fetcher
                .prepare_native(Path::new("a.so"), bytes, &pinned)
                .expect("prepared");
        }
        let copy = fetcher.native_copy("a.so", &pinned).expect("known");
        assert_eq!(std::fs::read(&copy).expect("read"), bytes);
        assert_eq!(
            fetcher.native_copy("https://elsewhere.example/a.so", &pinned),
            None
        );
        rewrite_later(&copy, b"changed");
        assert_eq!(fetcher.native_copy("a.so", &pinned), None);
    }

    #[test]
    fn eviction_counts_compiled_modules() {
        let cache = Scratch::new("evict-compiled");
        let compiled = compiled_modules(&cache.0);
        std::fs::create_dir_all(&compiled).expect("dir");
        let now = SystemTime::now();
        let downloaded = made("a", "");
        let [older, newer] = ["b", "c"].map(|digit| made(digit, ".e.cwasm"));
        for (path, hours) in [
            (cache.0.join(&downloaded), 3),
            (compiled.join(&older), 4),
            (compiled.join(&newer), 2),
        ] {
            write_aged(&path, 100, hours * HOUR, now);
        }
        evict(&cache.0, 250, now);
        assert_eq!(names(&cache.0), [&*downloaded, "compiled"]);
        assert_eq!(names(&compiled), [&*newer]);
        evict(&cache.0, 150, now);
        assert_eq!(names(&cache.0), ["compiled"]);
        assert_eq!(names(&compiled), [&*newer]);
    }

    fn fetch_with(
        base: &str,
        answers: &[(&str, &[u8])],
        policy: &'static PluginPolicy,
        url: &str,
        body: &[u8],
    ) -> (Result<Fetched, PluginError>, Vec<String>) {
        let cache = Scratch::new("policy");
        let download = Arc::new(Scripted::new(answers));
        let base = if base.starts_with("https:") {
            Base::Url(base.to_owned())
        } else {
            Base::Directory(PathBuf::from(base))
        };
        let mut fetcher = Fetcher::new(base, Some(cache.0.clone()), download.clone(), policy);
        let result = fetcher.fetch(url, &sha256_hex(body), body.len() as u64);
        (result, download.asked())
    }

    #[test]
    fn a_reference_to_another_origin_is_fetched_only_when_listed() {
        let cdn = "https://cdn.example.net/a.wasm";
        let answers: &[(&str, &[u8])] = &[(cdn, b"x")];
        let (refused, asked) = fetch_with(MANIFEST, answers, manifest_policy(), cdn, b"x");
        let refused = refused.expect_err("refused");
        assert_eq!(refused.code, codes::REFUSED);
        assert!(refused.message.contains("--plugin-origins"), "{refused}");
        assert_eq!(asked, Vec::<String>::new());
        let listed = policy(&[(
            "--plugin-origins",
            "https://example.com,https://cdn.example.net",
        )]);
        let (fetched, asked) = fetch_with(MANIFEST, answers, listed, cdn, b"x");
        fetched.expect("fetched");
        assert_eq!(asked, [cdn]);
        // A local manifest has no origin of its own.
        let (local, asked) = fetch_with("/plugins/p", answers, manifest_policy(), cdn, b"x");
        assert_eq!(local.expect_err("refused").code, codes::REFUSED);
        assert_eq!(asked, Vec::<String>::new());
        let (refused, asked) =
            fetch_with(MANIFEST, &[(URL, b"x")], &DEFAULT_POLICY, "a.wasm", b"x");
        assert_eq!(refused.expect_err("refused").code, codes::REFUSED);
        assert_eq!(asked, Vec::<String>::new());
    }

    #[test]
    fn redirects_stay_on_allowed_origins_and_end_after_five_hops() {
        let manifest_only = manifest_policy();
        let elsewhere: &[(&str, &[u8])] = &[
            (URL, b"->https://cdn.example.net/a.wasm"),
            ("https://cdn.example.net/a.wasm", b"x"),
        ];
        let (refused, asked) = fetch_with(MANIFEST, elsewhere, manifest_only, "a.wasm", b"x");
        let refused = refused.expect_err("refused");
        assert_eq!(refused.code, codes::REFUSED, "{refused}");
        assert_eq!(asked, [URL]);
        let same: &[(&str, &[u8])] = &[
            (URL, b"->/q/a.wasm?v=2"),
            ("https://example.com/q/a.wasm?v=2", b"->b.wasm"),
            ("https://example.com/q/b.wasm", b"->//example.com/c.wasm"),
            ("https://example.com/c.wasm", b"x"),
        ];
        let (fetched, asked) = fetch_with(MANIFEST, same, manifest_only, "a.wasm", b"x");
        fetched.expect("followed");
        assert_eq!(asked.len(), 4);
        let to_http: &[(&str, &[u8])] = &[(URL, b"->http://example.com/a.wasm")];
        let (refused, _) = fetch_with(MANIFEST, to_http, manifest_only, "a.wasm", b"x");
        assert_eq!(refused.expect_err("refused").code, codes::REFUSED);
        let hops: Vec<(String, Vec<u8>)> = (0..6)
            .map(|hop| {
                (
                    format!("https://example.com/p/{hop}.wasm"),
                    format!("->{}.wasm", hop + 1).into_bytes(),
                )
            })
            .chain([("https://example.com/p/6.wasm".to_owned(), b"x".to_vec())])
            .collect();
        let answers: Vec<(&str, &[u8])> = hops
            .iter()
            .map(|(url, body)| (url.as_str(), body.as_slice()))
            .collect();
        let (five, _) = fetch_with(MANIFEST, &answers[1..], manifest_only, "1.wasm", b"x");
        five.expect("five hops");
        let (six, asked) = fetch_with(MANIFEST, &answers, manifest_only, "0.wasm", b"x");
        let six = six.expect_err("six hops");
        assert_eq!(six.code, codes::FETCH_FAILED);
        assert!(six.message.contains("more than 5 redirects"), "{six}");
        assert_eq!(asked.len(), 6);
    }

    #[test]
    fn a_redirected_manifest_resolves_against_the_requested_url() {
        let manifest_only = manifest_policy();
        let text = b"{}";
        let answers: &[(&str, &[u8])] = &[
            (MANIFEST, b"->/v2/manifest.json"),
            ("https://example.com/v2/manifest.json", text),
        ];
        let download = Scripted::new(answers);
        let (_, base) =
            manifest(MANIFEST, &sha256_hex(text), &download, manifest_only).expect("manifest");
        assert_eq!(base, Base::Url(MANIFEST.to_owned()));
        let away: &[(&str, &[u8])] = &[(MANIFEST, b"->https://other.example.org/m.json")];
        let refused = manifest(
            MANIFEST,
            &sha256_hex(text),
            &Scripted::new(away),
            manifest_only,
        )
        .expect_err("refused");
        assert_eq!(refused.code, codes::REFUSED);
    }

    #[test]
    fn the_operator_policy_refuses_a_manifest_before_it_is_read_or_contacted() {
        let download = Scripted::default();
        let none = policy(&[("--plugin-origins", "none")]);
        let refused = manifest(MANIFEST, &"0".repeat(64), &download, none).expect_err("refused");
        assert_eq!(refused.code, codes::REFUSED);
        assert!(
            refused.message.contains("--plugin-origins none"),
            "{refused}"
        );
        let listed = policy(&[("--plugin-origins", "https://cdn.example.net")]);
        let refused = manifest(MANIFEST, &"0".repeat(64), &download, listed).expect_err("refused");
        assert_eq!(refused.code, codes::REFUSED);
        assert_eq!(download.asked(), Vec::<String>::new());

        let root = Scratch::new("root");
        let inside = root.0.join("inside");
        let outside = Scratch::new("outside");
        std::fs::create_dir_all(&inside).expect("dir");
        std::fs::create_dir_all(&outside.0).expect("dir");
        std::fs::write(inside.join("manifest.json"), b"{}").expect("manifest");
        std::fs::write(outside.0.join("manifest.json"), b"{}").expect("manifest");
        let rooted = policy(&[("--plugin-root", inside.to_str().expect("utf-8"))]);
        let pinned = sha256_hex(b"{}");
        let read = |path: &Path, policy| {
            manifest(path.to_str().expect("utf-8"), &pinned, &download, policy)
        };
        read(&inside.join("manifest.json"), rooted).expect("inside");
        for refused in [
            outside.0.join("manifest.json"),
            inside
                .join("../inside/../../")
                .join(outside.0.file_name().expect("name"))
                .join("manifest.json"),
            inside.join("none.json"),
        ] {
            let error = read(&refused, rooted).expect_err("refused");
            assert_eq!(error.code, codes::REFUSED, "{}", refused.display());
            assert!(error.message.contains("--plugin-root"), "{error}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.0.join("manifest.json"), inside.join("link.json"))
                .expect("link");
            let error = read(&inside.join("link.json"), rooted).expect_err("refused");
            assert_eq!(error.code, codes::REFUSED);
        }
        let no_local = policy(&[("--plugin-root", "none")]);
        let error = read(&inside.join("manifest.json"), no_local).expect_err("refused");
        assert_eq!(error.code, codes::REFUSED);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_native_library_loads_from_a_private_copy_of_the_checked_bytes() {
        let cache = Scratch::new("native");
        let plugin = Scratch::new("native-plugin");
        std::fs::create_dir_all(&plugin.0).expect("dir");
        let source = plugin.0.join("libplugin.so");
        let checked = b"checked library bytes";
        let pinned = sha256_hex(checked);
        // The file is replaced after the loader read and checked it.
        std::fs::write(&source, b"swapped library bytes").expect("swap");
        let mut fetcher = Fetcher::new(
            Base::Directory(plugin.0.clone()),
            Some(cache.0.clone()),
            Arc::new(Scripted::default()),
            &DEFAULT_POLICY,
        );
        let copy = fetcher
            .prepare_native(&source, checked, &pinned)
            .expect("prepared");
        assert_eq!(copy, cache.0.join("native").join(format!("{pinned}.so")));
        assert_eq!(std::fs::read(&copy).expect("copy"), checked);
        // A copy with other bytes under the pinned name is replaced, not used.
        std::fs::write(&copy, b"stale").expect("stale");
        let again = fetcher
            .prepare_native(&source, checked, &pinned)
            .expect("prepared");
        assert_eq!(std::fs::read(&again).expect("copy"), checked);
        assert_eq!(names(&cache.0.join("native")), [format!("{pinned}.so")]);
        let mut homeless = Fetcher::new(
            Base::Directory(plugin.0.clone()),
            None,
            Arc::new(Scripted::default()),
            &DEFAULT_POLICY,
        );
        let error = homeless
            .prepare_native(&source, checked, &pinned)
            .expect_err("no cache");
        assert_eq!(error.code, codes::LOAD_FAILED);
        assert!(error.message.contains("ALPHA2_PLUGIN_CACHE"), "{error}");
    }

    #[test]
    fn a_refused_location_shows_no_user_info_query_or_fragment() {
        let secret =
            |error: &PluginError| error.message.contains("pw") || error.message.contains("abc");
        let refused = manifest_location("ftp://user:pw@example.com/m?token=abc").expect_err("ftp");
        assert!(!secret(&refused), "{}", refused.message);
        let reference = Base::Directory(PathBuf::from("/p"))
            .resolve("http://user:pw@example.com/a.wasm?token=abc")
            .expect_err("http");
        assert!(!secret(&reference), "{}", reference.message);
        let failed = manifest(
            "https://user:pw@127.0.0.1:1/m.json?token=abc",
            &"0".repeat(64),
            &*https(PrivateAddresses::Allow),
            policy(&[
                ("--plugin-origins", "manifest"),
                ("--plugin-private-addresses", "allow"),
            ]),
        )
        .expect_err("nothing listens");
        assert_eq!(failed.code, codes::FETCH_FAILED);
        assert!(!secret(&failed), "{}", failed.message);
        let refused = manifest(
            "https://user:pw@127.0.0.1:1/m.json?token=abc",
            &"0".repeat(64),
            &*https(PrivateAddresses::Refuse),
            manifest_policy(),
        )
        .expect_err("loopback refused");
        assert_eq!(refused.code, codes::REFUSED);
        assert!(!secret(&refused), "{}", refused.message);
    }

    #[test]
    fn a_manifest_names_https_urls_and_paths_under_itself() {
        let remote = Base::Url("https://example.com/p/manifest.json".to_owned());
        assert_eq!(
            remote.resolve("https://cdn.example.com/a.wasm"),
            Ok(Location::Url("https://cdn.example.com/a.wasm".to_owned()))
        );
        assert_eq!(
            remote.resolve("a.wasm"),
            Ok(Location::Url("https://example.com/p/a.wasm".to_owned()))
        );
        let local = Base::Directory(PathBuf::from("/plugins/p"));
        assert_eq!(
            local.resolve("x/a.wasm"),
            Ok(Location::Path(PathBuf::from("/plugins/p/x/a.wasm")))
        );
        for base in [remote, local] {
            for refused in [
                "file:///etc/hostname",
                "/etc/hostname",
                "../a.wasm",
                "http://example.com/a.wasm",
                "data:text/plain,x",
            ] {
                assert_eq!(
                    base.resolve(refused).expect_err(refused).code,
                    codes::LOAD_FAILED
                );
            }
        }
    }

    #[test]
    fn a_request_names_its_manifest_by_https_or_file_url_or_path() {
        assert_eq!(
            manifest_location("https://example.com/p/manifest.json"),
            Ok(Location::Url(
                "https://example.com/p/manifest.json".to_owned()
            ))
        );
        assert_eq!(
            manifest_location("file:///tmp/a%20b/manifest.json"),
            Ok(Location::Path(PathBuf::from("/tmp/a b/manifest.json")))
        );
        assert_eq!(
            manifest_location("p/manifest.json"),
            Ok(Location::Path(PathBuf::from("p/manifest.json")))
        );
        for refused in [
            "http://example.com/manifest.json",
            "ftp://example.com/m",
            "file://server/share/manifest.json",
        ] {
            assert_eq!(
                manifest_location(refused).expect_err(refused).code,
                codes::FETCH_FAILED
            );
        }
    }

    #[test]
    fn a_manifest_is_checked_against_its_pinned_hash() {
        let dir =
            std::env::temp_dir().join(format!("alpha2-plugin-manifest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("manifest.json");
        std::fs::write(&path, b"{}").expect("manifest");
        let pinned = sha256_hex(b"{}");
        let any_root = policy(&[("--plugin-root", "any")]);
        let (text, base) = manifest(
            path.to_str().expect("utf-8"),
            &pinned,
            &*https(PrivateAddresses::Refuse),
            any_root,
        )
        .expect("read");
        assert_eq!(
            (text.as_str(), base),
            (
                "{}",
                Base::Directory(std::fs::canonicalize(&dir).expect("canonical"))
            )
        );
        let wrong = manifest(
            path.to_str().expect("utf-8"),
            &"0".repeat(64),
            &*https(PrivateAddresses::Refuse),
            any_root,
        )
        .expect_err("refused");
        assert_eq!(wrong.code, codes::HASH_MISMATCH);
        assert!(!wrong.message.contains(&pinned), "{}", wrong.message);
        let missing = manifest(
            dir.join("none.json").to_str().expect("utf-8"),
            &pinned,
            &*https(PrivateAddresses::Refuse),
            any_root,
        )
        .expect_err("refused");
        assert_eq!(missing.code, codes::FETCH_FAILED);
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn default_policy_refuses_local_and_https_manifests() {
        let dir = Scratch::new("default-refuse");
        std::fs::create_dir_all(&dir.0).expect("dir");
        let path = dir.0.join("manifest.json");
        std::fs::write(&path, b"{}").expect("manifest");
        let download = Scripted::default();
        let local = manifest(
            path.to_str().expect("utf-8"),
            &sha256_hex(b"{}"),
            &download,
            &DEFAULT_POLICY,
        )
        .expect_err("local refused by default");
        assert_eq!(local.code, codes::REFUSED);
        assert!(local.message.contains("--plugin-root"), "{}", local.message);
        let remote = manifest(MANIFEST, &sha256_hex(b"{}"), &download, &DEFAULT_POLICY)
            .expect_err("remote refused by default");
        assert_eq!(remote.code, codes::REFUSED);
        assert!(
            remote.message.contains("--plugin-origins"),
            "{}",
            remote.message
        );
        assert_eq!(download.asked(), Vec::<String>::new());
    }

    #[test]
    fn a_redirect_target_with_letters_or_a_space_is_followed_escaped() {
        use crate::tests::https_server::{HttpsServer, TestRequest, TestResponse};

        for (target, asked) in [
            ("/ok/m.json?n=\u{d55c}", "/ok/m.json?n=%ED%95%9C"),
            ("/ok/a b.json", "/ok/a%20b.json"),
        ] {
            let server = HttpsServer::start(move |request: &TestRequest| {
                if request.path.starts_with("/ok") {
                    TestResponse {
                        status: 200,
                        headers: Vec::new(),
                        body: b"{}".to_vec(),
                    }
                } else {
                    TestResponse::status(302).header("Location", target)
                }
            });
            crate::net_policy::trust_test_root(server.root());
            let listed = policy(&[("--plugin-origins", &server.origin())]);
            let (text, _) = manifest(
                &server.url("/manifest.json"),
                &sha256_hex(b"{}"),
                &*https(PrivateAddresses::Allow),
                listed,
            )
            .unwrap_or_else(|error| panic!("{target}: {error}"));
            assert_eq!(text, "{}");
            assert_eq!(server.requests()[1].path, asked);
        }
    }

    #[test]
    fn plugin_https_refuses_non_global_addresses_unless_allowed() {
        use crate::tests::https_server::{HttpsServer, TestRequest, TestResponse};

        let body = b"{}";
        let server = HttpsServer::start(move |_: &TestRequest| TestResponse {
            status: 200,
            headers: Vec::new(),
            body: body.to_vec(),
        });
        crate::net_policy::trust_test_root(server.root());
        let listed = policy(&[("--plugin-origins", &server.origin())]);
        let refused = manifest(
            &server.url("/manifest.json"),
            &sha256_hex(body),
            &*https(PrivateAddresses::Refuse),
            listed,
        )
        .expect_err("loopback must be refused");
        assert_eq!(refused.code, codes::REFUSED, "{refused}");
        assert!(
            refused.message.contains("--plugin-private-addresses allow"),
            "{}",
            refused.message
        );
        assert_eq!(server.connections(), 0);

        for target in [
            "https://127.0.0.1/manifest.json",
            "https://10.0.0.1/manifest.json",
            "https://192.168.1.1/manifest.json",
            "https://169.254.169.254/latest/meta-data/",
            "https://[64:ff9b::127.0.0.1]/manifest.json",
            "https://[100::1]/manifest.json",
        ] {
            let error = manifest(
                target,
                &sha256_hex(body),
                &*https(PrivateAddresses::Refuse),
                manifest_policy(),
            )
            .expect_err(target);
            assert_eq!(error.code, codes::REFUSED, "{target}: {error}");
            assert!(
                error.message.contains("--plugin-private-addresses allow"),
                "{target}: {error}"
            );
        }

        let allowed = manifest(
            &server.url("/manifest.json"),
            &sha256_hex(body),
            &*https(PrivateAddresses::Allow),
            listed,
        )
        .expect("allowed with --plugin-private-addresses allow");
        assert_eq!(allowed.0, "{}");
        assert_eq!(server.connections(), 1);
    }

    #[test]
    fn local_manifest_and_artifact_symlinks_cannot_escape_root() {
        let root = Scratch::new("symlink-root");
        let plugin = root.0.join("plugin");
        let outside = Scratch::new("symlink-outside");
        std::fs::create_dir_all(&plugin).expect("plugin dir");
        std::fs::create_dir_all(&outside.0).expect("outside dir");
        let manifest_path = plugin.join("manifest.json");
        std::fs::write(&manifest_path, b"{}").expect("manifest");
        let inside_wasm = plugin.join("ok.wasm");
        std::fs::write(&inside_wasm, b"ok").expect("ok");
        let secret = outside.0.join("secret.bin");
        std::fs::write(&secret, b"secret").expect("secret");

        let rooted = policy(&[("--plugin-root", root.0.to_str().expect("utf-8"))]);
        let download = Arc::new(Scripted::default());

        #[cfg(unix)]
        {
            let outside_link = outside.0.join("manifest.json");
            std::os::unix::fs::symlink(&manifest_path, &outside_link).expect("outside symlink");
            let (_, base) = manifest(
                outside_link.to_str().expect("utf-8"),
                &sha256_hex(b"{}"),
                &*download,
                rooted,
            )
            .expect("canonical target is inside root");
            assert_eq!(
                base,
                Base::Directory(std::fs::canonicalize(&plugin).expect("canonical plugin"))
            );

            std::os::unix::fs::symlink(&secret, plugin.join("escape.wasm")).expect("escape");
            let mut fetcher = Fetcher::new(base, None, download.clone(), rooted);
            let ok = fetcher
                .fetch("ok.wasm", &sha256_hex(b"ok"), 2)
                .expect("inside artifact");
            assert_eq!(
                ok.path,
                std::fs::canonicalize(&inside_wasm).expect("canonical")
            );
            let escaped = fetcher
                .fetch("escape.wasm", &sha256_hex(b"secret"), 6)
                .expect_err("symlink escape refused");
            assert_eq!(escaped.code, codes::REFUSED, "{escaped}");
        }

        let mut fetcher = Fetcher::new(
            Base::Directory(std::fs::canonicalize(&plugin).expect("canonical")),
            None,
            download,
            rooted,
        );
        for bad in ["a?/../../secret", "a#../../secret"] {
            let err = fetcher.fetch(bad, &sha256_hex(b"x"), 1).expect_err(bad);
            assert_eq!(err.code, codes::LOAD_FAILED, "{bad}: {err}");
        }
    }

    #[test]
    fn signed_digest_sidecar_detects_tampering_and_symlinks() {
        let cancel = CancelToken::default();
        let transfer = Transfer { cancel: &cancel };
        let dir = Scratch::new("signed-digest");
        std::fs::create_dir_all(&dir.0).expect("dir");
        let binary = dir.0.join("deadbeef.dylib");
        let partial = dir.0.join("deadbeef.partial");
        std::fs::write(&partial, b"signed-binary").expect("partial");
        write_signed_digest(&binary, &partial, &transfer).expect("sidecar");
        std::fs::rename(&partial, &binary).expect("rename");
        assert!(verify_signed_digest(&binary, &transfer).expect("checked"));

        std::fs::write(&binary, b"tampered-binary").expect("tamper");
        assert!(!verify_signed_digest(&binary, &transfer).expect("checked"));

        #[cfg(unix)]
        {
            let other = dir.0.join("other.dylib");
            std::fs::write(&other, b"signed-binary").expect("other");
            std::fs::remove_file(&binary).expect("remove");
            std::os::unix::fs::symlink(&other, &binary).expect("symlink");
            assert!(!verify_signed_digest(&binary, &transfer).expect("checked"));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_native_copy_rejects_attacker_replaced_adhoc_signed_binary() {
        let cache = Scratch::new("macos-native-tamper");
        let plugin = Scratch::new("macos-native-plugin");
        std::fs::create_dir_all(&plugin.0).expect("dir");
        let genuine = std::fs::read("/usr/bin/true").expect("genuine Mach-O");
        let impostor = std::fs::read("/usr/bin/false").expect("impostor Mach-O");
        assert_ne!(genuine, impostor);
        let pinned = sha256_hex(&genuine);
        let source = plugin.0.join("libplugin.dylib");
        let mut fetcher = Fetcher::new(
            Base::Directory(plugin.0.clone()),
            Some(cache.0.clone()),
            Arc::new(Scripted::default()),
            &DEFAULT_POLICY,
        );
        let copy = fetcher
            .prepare_native(&source, &genuine, &pinned)
            .expect("prepared");
        let cancel = CancelToken::default();
        let transfer = Transfer { cancel: &cancel };
        let usable = |copy: &Path| {
            usable_native_copy(copy, &pinned, genuine.len() as u64, &transfer).expect("checked")
        };
        assert!(usable(&copy));

        std::fs::write(&copy, &impostor).expect("replace");
        let status = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-", "--identifier", &pinned])
            .arg(&copy)
            .status()
            .expect("codesign");
        assert!(status.success());
        assert!(!usable(&copy));

        let restored = fetcher
            .prepare_native(&source, &genuine, &pinned)
            .expect("restored");
        assert!(usable(&restored));
    }
}
