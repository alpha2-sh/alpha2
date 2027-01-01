//! Remote media read by byte range, behind a [`RangeTransport`] the host supplies.
//!
//! One [`RemoteSession`] per request probes each URL once ([`RemoteObject`]), holds the blocks
//! fetched for it, and hands out readers ([`RemoteReader`], [`RemoteStream`]) that wait for bytes
//! while marking the request's watches, so a network wait is never taken for a stalled decoder.

mod cache;
mod fetch;
mod flight;
mod location;
mod protocol;
mod reader;
mod signature;

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use alpha2_media::{CancelToken, SourceUrl};

pub use location::{SourceLocation, decode_error};
pub use reader::{RemoteReader, RemoteStream};

use cache::BlockCache;
use flight::Flights;
use protocol::ObjectFacts;

/// Blocks are this long and aligned to the object's offsets.
pub const BLOCK_BYTES: u64 = 256 * 1024;
/// The smallest block cache a request may ask for.
pub const MIN_CACHE_BYTES: u64 = 4 * 1024 * 1024;
/// The block cache of a request that names none, before it is fitted to the machine.
pub const DEFAULT_CACHE_BYTES: u64 = 64 * 1024 * 1024;
/// What a server must send to count as sending, which every limit on waiting goes by.
///
/// An attempt at a range that brought it is no failed one and is continued at once from the next
/// unread byte; otherwise the next attempt waits for the [`BACKOFF`] or a longer `Retry-After`,
/// and [`MAX_ATTEMPTS`] such attempts in a row fail the range. An attempt ends when reading its
/// body took [`BODY_IDLE_TIMEOUT`] without bringing it, and a waiting read when it did not see it
/// for [`NO_PROGRESS_LIMIT`]. After a failed attempt the next request asks for one
/// [`BLOCK_BYTES`], and each answered request doubles that.
pub const LEAST_PROGRESS: u64 = 16 * 1024;
/// Attempts in a row that bring less than [`LEAST_PROGRESS`] of a range before it fails.
pub const MAX_ATTEMPTS: usize = 5;
/// The waits between attempts.
pub const BACKOFF: [Duration; MAX_ATTEMPTS - 1] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];
/// A read waiting this long without [`LEAST_PROGRESS`] of what it waits for fails as unreachable.
pub const NO_PROGRESS_LIMIT: Duration = Duration::from_secs(30);
/// The longest `Retry-After` a busy failure reports.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// URLs [`RemoteSession::open_all`] probes at once; their first blocks fit [`MIN_CACHE_BYTES`].
pub const PROBES_AT_ONCE: usize = 8;
/// How long a transport may take to connect, TLS included.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a transport may wait for a response head.
pub const HEAD_TIMEOUT: Duration = Duration::from_secs(15);
/// How long reading a response body may take to bring [`LEAST_PROGRESS`].
pub const BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const WAIT_POLL: Duration = Duration::from_millis(5);

/// One `GET` of a byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeRequest {
    /// The URL, query included.
    pub url: String,
    /// The first byte asked for.
    pub first: u64,
    /// The last byte asked for, inclusive.
    pub last: u64,
    /// The validator every range after the probe sends.
    pub precondition: Option<Precondition>,
}

impl RangeRequest {
    /// The `Range` header value.
    #[must_use]
    pub fn range_header(&self) -> String {
        format!("bytes={}-{}", self.first, self.last)
    }
}

/// A conditional request header (RFC 9110 section 13.1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Precondition {
    /// `If-Match` with the probe's strong entity tag.
    IfMatch(String),
    /// `If-Unmodified-Since` with the probe's `Last-Modified`.
    IfUnmodifiedSince(String),
}

impl Precondition {
    /// The header's name and value.
    #[must_use]
    pub fn header(&self) -> (&'static str, &str) {
        match self {
            Self::IfMatch(tag) => ("If-Match", tag),
            Self::IfUnmodifiedSince(date) => ("If-Unmodified-Since", date),
        }
    }
}

/// The response headers a range read looks at, each its first value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResponseHeaders {
    /// `Content-Range`.
    pub content_range: Option<String>,
    /// `Content-Encoding`.
    pub content_encoding: Option<String>,
    /// `Content-Type`.
    pub content_type: Option<String>,
    /// `ETag`.
    pub etag: Option<String>,
    /// `Last-Modified`.
    pub last_modified: Option<String>,
    /// `Retry-After`.
    pub retry_after: Option<String>,
    /// `Date`.
    pub date: Option<String>,
}

/// A response that is not a redirect, with its body unread.
pub struct RangeResponse {
    /// The status code.
    pub status: u16,
    /// The headers read.
    pub headers: ResponseHeaders,
    /// The body. A transport may keep the connection once a read returned 0; dropping the body
    /// earlier drops the connection.
    pub body: Box<dyn Read + Send>,
}

impl RangeResponse {
    fn retry_delay(&self) -> Option<Duration> {
        self.headers.retry_after.as_deref().and_then(|value| {
            let date = self.headers.date.as_deref().and_then(protocol::http_date);
            protocol::retry_after(value, date.unwrap_or_else(std::time::SystemTime::now))
        })
    }
}

/// Why the transport has no response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransportFailure {
    /// The operator's policy refused the target before it was contacted.
    Refused {
        /// What refused it.
        policy: RefusalPolicy,
        /// Why, with the URL shown as [`shown_url`] shows it.
        message: String,
    },
    /// The certificate verifier or the TLS handshake refused the server; never tried again.
    Tls(String),
    /// A resolve, connect, TLS I/O or timeout failure; tried again.
    Unreachable(String),
    /// The host has no way to the server, such as a proxy setting it cannot use; never tried again.
    NoRoute(String),
    /// The server answered something no range read can use, such as too many redirects; never
    /// tried again.
    Rejected(String),
}

/// The operator rule that refused a URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalPolicy {
    /// The origin is not listed, or no origin is.
    Origins,
    /// A redirect left the listed origins.
    Redirect,
    /// The address is not global unicast.
    Address,
}

impl RefusalPolicy {
    /// The name `details.policy` carries.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Origins => "origins",
            Self::Redirect => "redirect",
            Self::Address => "address",
        }
    }
}

/// Sends range requests; the host's uses HTTPS, tests script the answers.
pub trait RangeTransport: Send + Sync {
    /// One `GET` of `request`, its redirects followed.
    ///
    /// # Errors
    /// Why there is no response.
    fn get(&self, request: &RangeRequest) -> Result<RangeResponse, TransportFailure>;
}

/// How a remote read failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteFailure {
    /// `MEDIA_REFUSED`.
    Refused(RefusalPolicy),
    /// `MEDIA_TLS_FAILED`.
    TlsFailed,
    /// `MEDIA_UNREACHABLE`.
    Unreachable,
    /// `MEDIA_BUSY`, with the server's delay in milliseconds, at most 60000.
    Busy {
        /// From `Retry-After`.
        retry_after_ms: u64,
    },
    /// `MEDIA_RANGE_UNSUPPORTED`.
    RangeUnsupported,
    /// `MEDIA_REJECTED`.
    Rejected,
    /// `MEDIA_CHANGED`.
    Changed,
    /// The probe answered `404` or `410`: the source is offline, as a missing file is.
    Offline,
    /// The probe answered `416` for an empty object, which holds no media.
    Empty,
    /// The request's cancel was seen.
    Cancelled,
}

impl RemoteFailure {
    /// The protocol code a request fails with.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Refused(_) => "MEDIA_REFUSED",
            Self::TlsFailed => "MEDIA_TLS_FAILED",
            Self::Unreachable => "MEDIA_UNREACHABLE",
            Self::Busy { .. } => "MEDIA_BUSY",
            Self::RangeUnsupported | Self::Empty => "MEDIA_RANGE_UNSUPPORTED",
            Self::Rejected | Self::Offline => "MEDIA_REJECTED",
            Self::Changed => "MEDIA_CHANGED",
            Self::Cancelled => "CANCELLED",
        }
    }
}

/// A remote read's failure, its message showing the URL as [`shown_url`] does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteError {
    /// What failed.
    pub failure: RemoteFailure,
    /// What happened.
    pub message: String,
    /// The status the server answered, when it answered.
    pub status: Option<u16>,
    /// The URL read, when a reader failed.
    pub url: Option<SourceUrl>,
}

impl RemoteError {
    /// A failure with no status.
    pub fn new(failure: RemoteFailure, message: impl Into<String>) -> Self {
        Self {
            failure,
            message: message.into(),
            status: None,
            url: None,
        }
    }

    /// The failure naming the URL a reader read.
    #[must_use]
    pub fn with_url(mut self, url: SourceUrl) -> Self {
        self.url = Some(url);
        self
    }

    /// The failure with the status the server answered.
    #[must_use]
    pub const fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    fn cancelled() -> Self {
        Self::new(RemoteFailure::Cancelled, "the request was cancelled")
    }

    /// The remote failure an I/O error from a reader carries, if it carries one.
    #[must_use]
    pub fn of(error: &std::io::Error) -> Option<&Self> {
        error.get_ref()?.downcast_ref()
    }
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for RemoteError {}

impl From<TransportFailure> for RemoteError {
    fn from(failure: TransportFailure) -> Self {
        match failure {
            TransportFailure::Refused { policy, message } => {
                Self::new(RemoteFailure::Refused(policy), message)
            }
            TransportFailure::Tls(message) => Self::new(RemoteFailure::TlsFailed, message),
            TransportFailure::Unreachable(message) | TransportFailure::NoRoute(message) => {
                Self::new(RemoteFailure::Unreachable, message)
            }
            TransportFailure::Rejected(message) => Self::new(RemoteFailure::Rejected, message),
        }
    }
}

impl From<RemoteError> for std::io::Error {
    fn from(error: RemoteError) -> Self {
        Self::other(error)
    }
}

pub use alpha2_media::shown_url;

pub(crate) trait Clock: Send + Sync {
    fn now(&self) -> Duration;
    fn sleep(&self, duration: Duration, stop: &dyn Fn() -> bool);
}

struct AwakeClock(alpha2_os::AwakeInstant);

impl Clock for AwakeClock {
    fn now(&self) -> Duration {
        self.0.elapsed()
    }

    fn sleep(&self, duration: Duration, stop: &dyn Fn() -> bool) {
        let until = self.now() + duration;
        while !stop() {
            let left = until.saturating_sub(self.now());
            if left.is_zero() {
                break;
            }
            std::thread::sleep(left.min(WAIT_POLL));
        }
    }
}

/// What a request's remote reads cost, for its `performance` report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RemoteCounts {
    /// Body bytes received.
    pub bytes: u64,
    /// `GET`s sent, retries included.
    pub requests: u64,
    /// `GET`s sent again after a failed attempt.
    pub retries: u64,
    /// Milliseconds readers waited for bytes.
    pub read_wait_ms: u64,
}

#[derive(Default)]
struct Counters {
    bytes: AtomicU64,
    requests: AtomicU64,
    retries: AtomicU64,
    read_wait_ns: AtomicU64,
}

struct Shared {
    transport: Arc<dyn RangeTransport>,
    cancel: CancelToken,
    clock: Arc<dyn Clock>,
    cache: Mutex<BlockCache>,
    counters: Counters,
    readers: AtomicUsize,
    next_object: AtomicU64,
}

impl Shared {
    fn cache(&self) -> std::sync::MutexGuard<'_, BlockCache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn window_cap(&self) -> u64 {
        let readers = self.readers.load(Ordering::Acquire).max(1) as u64;
        let share = self.cache().budget() / 2 / readers;
        (share / BLOCK_BYTES).max(1) * BLOCK_BYTES
    }

    fn waiting(&self) -> Result<(), RemoteError> {
        crate::request_watch::beat_request();
        crate::recovery::report_decode_progress();
        if self.cancel.is_cancelled() {
            return Err(RemoteError::cancelled());
        }
        Ok(())
    }

    fn waited(&self, since: Duration) {
        let waited = self.clock.now().saturating_sub(since);
        crate::recovery::report_input_wait(waited);
        self.counters.read_wait_ns.fetch_add(
            u64::try_from(waited.as_nanos()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
    }
}

/// The remote reads of one request: each URL probed once, one block cache, one cancel.
///
/// Sessions share nothing, so a request reads only bytes its own URLs were answered with.
pub struct RemoteSession {
    shared: Arc<Shared>,
    objects: Mutex<HashMap<String, Result<Arc<RemoteObject>, RemoteError>>>,
}

impl RemoteSession {
    /// A session reading through `transport`, holding at most `cache_bytes` of blocks (at least
    /// one per reader), stopped by `cancel`.
    #[must_use]
    pub fn new(transport: Arc<dyn RangeTransport>, cancel: CancelToken, cache_bytes: u64) -> Self {
        Self::with_clock(
            transport,
            cancel,
            cache_bytes,
            Arc::new(AwakeClock(alpha2_os::AwakeInstant::now())),
        )
    }

    pub(crate) fn with_clock(
        transport: Arc<dyn RangeTransport>,
        cancel: CancelToken,
        cache_bytes: u64,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                transport,
                cancel,
                clock,
                cache: Mutex::new(BlockCache::new(cache_bytes)),
                counters: Counters::default(),
                readers: AtomicUsize::new(0),
                next_object: AtomicU64::new(0),
            }),
            objects: Mutex::new(HashMap::new()),
        }
    }

    fn objects(
        &self,
    ) -> std::sync::MutexGuard<'_, HashMap<String, Result<Arc<RemoteObject>, RemoteError>>> {
        self.objects.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `url` was probed in this session, whatever it answered.
    #[must_use]
    pub fn has_probed(&self, url: &str) -> bool {
        self.objects().contains_key(url)
    }

    /// The object at `url`, probed on its first open in this session: a `GET` of the first block
    /// that must answer `206` with a numeric total, an identity body and a validator. A failure
    /// is kept as an object is: `url` is not asked again.
    ///
    /// # Errors
    /// The probe's failure: [`RemoteFailure::Offline`] for `404` and `410`,
    /// [`RemoteFailure::Empty`] for an empty object, or the code the failure maps to.
    pub fn open(&self, url: &str) -> Result<Arc<RemoteObject>, RemoteError> {
        self.open_all([url]);
        self.objects()
            .get(url)
            .cloned()
            .unwrap_or_else(|| Err(RemoteError::cancelled()))
    }

    /// Probes those of `urls` the session has not probed yet, [`PROBES_AT_ONCE`] at a time in
    /// their order, for [`Self::open`] to answer without a wait.
    pub fn open_all<'a>(&self, urls: impl IntoIterator<Item = &'a str>) {
        let mut seen = HashSet::new();
        let unknown = urls
            .into_iter()
            .filter(|url| seen.insert(*url) && !self.has_probed(url))
            .collect::<Vec<_>>();
        if unknown.is_empty() {
            return;
        }
        fetch::probe_all(&self.shared, &unknown, |url, found| {
            let object = found.map(|(facts, first_block)| {
                let id = self.shared.next_object.fetch_add(1, Ordering::Relaxed);
                self.shared.cache().insert((id, 0), Arc::from(first_block));
                Arc::new(RemoteObject {
                    id,
                    url: url.to_owned(),
                    shown: shown_url(url),
                    facts,
                    shared: Arc::clone(&self.shared),
                    flights: Flights::default(),
                })
            });
            self.objects().entry(url.to_owned()).or_insert(object);
        });
    }

    /// What the session's reads cost so far.
    #[must_use]
    pub fn counts(&self) -> RemoteCounts {
        let counters = &self.shared.counters;
        RemoteCounts {
            bytes: counters.bytes.load(Ordering::Relaxed),
            requests: counters.requests.load(Ordering::Relaxed),
            retries: counters.retries.load(Ordering::Relaxed),
            read_wait_ms: counters.read_wait_ns.load(Ordering::Relaxed) / 1_000_000,
        }
    }

    /// The bytes the block cache holds now.
    #[must_use]
    pub fn cached_bytes(&self) -> u64 {
        self.shared.cache().held()
    }
}

/// An object and its version, for a key that outlives the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectIdentity<'a> {
    /// The URL with the query that names the object, without the parameters of a known signature
    /// scheme. Not for messages: an unknown scheme's signature stays in it.
    pub url: String,
    /// The probe's `ETag`.
    pub etag: Option<&'a str>,
    /// The probe's `Last-Modified`.
    pub last_modified: Option<&'a str>,
    /// Bytes.
    pub length: u64,
}

/// One URL as the probe found it: its length and validator, its blocks in the session's cache.
pub struct RemoteObject {
    id: u64,
    url: String,
    shown: String,
    facts: ObjectFacts,
    shared: Arc<Shared>,
    flights: Flights,
}

impl RemoteObject {
    /// The object's length in bytes.
    #[must_use]
    pub const fn len(&self) -> u64 {
        self.facts.total
    }

    /// Whether the object holds no byte; a probed object never is.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.facts.total == 0
    }

    fn source_url(&self) -> SourceUrl {
        SourceUrl::new(&self.url, &self.shown)
    }

    /// The URL as messages show it.
    #[must_use]
    pub fn shown_url(&self) -> &str {
        &self.shown
    }

    /// The probe's `ETag` as sent, strong or weak, if it named one.
    #[must_use]
    pub fn etag(&self) -> Option<&str> {
        self.facts.etag.as_deref()
    }

    /// The probe's `Last-Modified`, if it named one.
    #[must_use]
    pub fn last_modified(&self) -> Option<&str> {
        self.facts.last_modified.as_deref()
    }

    /// The probe's `Last-Modified` in Unix milliseconds, when it named a date that parses.
    #[must_use]
    pub fn last_modified_ms(&self) -> Option<i64> {
        let date = protocol::http_date(self.last_modified()?)?;
        let since = date
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .ok()?;
        i64::try_from(since.as_millis()).ok()
    }

    /// What keeps this object apart from every other one and from its other versions.
    #[must_use]
    pub fn identity(&self) -> ObjectIdentity<'_> {
        ObjectIdentity {
            url: signature::object_url(&self.url),
            etag: self.etag(),
            last_modified: self.last_modified(),
            length: self.len(),
        }
    }

    /// A reader at offset 0 that reads through the session's block cache.
    #[must_use]
    pub fn reader(self: &Arc<Self>) -> RemoteReader {
        RemoteReader::new(Arc::clone(self))
    }

    /// A reader of the whole object from its first byte that keeps only what it has not yet
    /// returned, past the block cache.
    #[must_use]
    pub fn stream(self: &Arc<Self>) -> RemoteStream {
        RemoteStream::new(Arc::clone(self))
    }
}

#[cfg(test)]
#[path = "../remote_tests.rs"]
mod tests;
