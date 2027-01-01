use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use alpha2_extensions::{
    BoundedWait, ExtensionError, NoResources, OpenSource, ProbeReport, Registry, ResourceResolver,
    SourceOpener, VisualSource, bounded_wait,
};
use alpha2_host_worker::{CancelCheck, LiveWorker, Parked, WireError, WorkerKind};
use alpha2_model::ProviderSource;
use alpha2_os::WorkerRegion;
use sha2::{Digest as _, Sha256};

use crate::failure::{end_of, not_started};
use crate::pool::{Lease, Pool};
use crate::protocol::{
    self, Failure, FontRefusal, HostMessage, MAX_MESSAGE_BYTES, MAX_PART_BYTES, MAX_QUESTIONS,
    Place, READER_WIRE_VERSION, ReaderMessage, tag,
};
use crate::source::ReaderSource;

const KIND: WorkerKind = WorkerKind {
    name: "reader",
    title: "source reader",
    shutdown: tag::SHUTDOWN,
};
const START_LIMIT: Duration = Duration::from_secs(30);
const RESET_LIMIT: Duration = Duration::from_secs(2);
const GROWTH_LIMIT: u64 = 64 << 20;
const LONGEST_LINE: usize = 4096;
const MAX_LINES: u32 = 64;

/// How a host starts a reader.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReaderCommand {
    /// The program, which calls [`crate::main`].
    pub program: PathBuf,
    /// What precedes the memory limit in its arguments.
    pub args: Vec<OsString>,
    /// Variables added to its environment.
    pub envs: Vec<(OsString, OsString)>,
}

/// How a host's readers run.
#[derive(Clone, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub struct ReaderPolicy {
    /// How one starts.
    pub command: ReaderCommand,
    /// The memory one may use, in bytes.
    pub memory_limit: u64,
    /// The time one call may take, without the time the host needs to answer its questions.
    pub call_limit: Duration,
    /// How many are kept for the next source.
    pub max_idle: usize,
}

impl ReaderPolicy {
    /// The default of [`Self::memory_limit`].
    pub const DEFAULT_MEMORY_LIMIT: u64 = alpha2_host_worker::MOST_DEFAULT_MEMORY_LIMIT;
    /// The default of [`Self::call_limit`].
    pub const DEFAULT_CALL_LIMIT: Duration = Duration::from_secs(30);
    /// The default of [`Self::max_idle`].
    pub const DEFAULT_MAX_IDLE: usize = 2;

    /// The defaults.
    #[must_use]
    pub const fn new(command: ReaderCommand) -> Self {
        Self {
            command,
            memory_limit: Self::DEFAULT_MEMORY_LIMIT,
            call_limit: Self::DEFAULT_CALL_LIMIT,
            max_idle: Self::DEFAULT_MAX_IDLE,
        }
    }
}

pub(crate) struct Answer {
    pub(crate) message: ReaderMessage,
    pub(crate) pixels: Option<Arc<[u8]>>,
}

pub(crate) struct LiveReader {
    live: LiveWorker,
    region: Option<WorkerRegion>,
    memory_limit: u64,
    call_limit: Duration,
    first_reset: Option<u64>,
}

impl Parked for LiveReader {
    fn is_alive(&self) -> bool {
        self.live.is_alive()
    }

    fn terminate(self) {
        self.live.terminate();
    }
}

pub(crate) struct NotStarted {
    pub(crate) error: ExtensionError,
    pub(crate) replaced: bool,
}

struct Request<'a> {
    message: HostMessage,
    sequence: u32,
    body: Option<&'a [u8]>,
    resolver: &'a dyn ResourceResolver,
    limit: Duration,
}

struct Clock {
    left: Duration,
    since: Instant,
    waiting: Option<BoundedWait>,
}

impl Clock {
    fn start(live: &LiveWorker, left: Duration) -> Self {
        live.arm(left);
        Self {
            left,
            since: Instant::now(),
            waiting: Some(bounded_wait()),
        }
    }

    fn stop(&mut self, live: &LiveWorker) {
        live.disarm();
        self.waiting = None;
        self.left = self.left.saturating_sub(self.since.elapsed());
    }
}

fn never() -> CancelCheck {
    Arc::new(|| false)
}

pub(crate) fn current_cancel() -> CancelCheck {
    alpha2_extensions::cancel_watch().unwrap_or_else(never)
}

const fn sequence_of(message: &ReaderMessage) -> Option<u32> {
    match message {
        ReaderMessage::Opened { sequence, .. }
        | ReaderMessage::Drawn { sequence, .. }
        | ReaderMessage::Probed { sequence, .. }
        | ReaderMessage::FontRead { sequence, .. }
        | ReaderMessage::Closed { sequence, .. }
        | ReaderMessage::Failed { sequence, .. } => Some(*sequence),
        _ => None,
    }
}

fn out_of_turn() -> WireError {
    WireError::Malformed("a message out of turn".to_owned())
}

impl LiveReader {
    pub(crate) fn start(policy: &ReaderPolicy, cancel: CancelCheck) -> Result<Self, NotStarted> {
        let mut command = Command::new(&policy.command.program);
        command
            .args(&policy.command.args)
            .arg(policy.memory_limit.to_string())
            .envs(policy.command.envs.iter().map(|(key, value)| (key, value)));
        let lines = AtomicU32::new(0);
        let live = LiveWorker::start(
            KIND,
            command,
            cancel,
            Some(policy.memory_limit),
            LONGEST_LINE,
            move |line| {
                if lines.fetch_add(1, Ordering::Relaxed) < MAX_LINES {
                    alpha2_os::diagnostic!(
                        "reader: {}",
                        alpha2_os::one_line(&String::from_utf8_lossy(line))
                    );
                }
            },
        )
        .map_err(|error| NotStarted {
            error: not_started(&error.to_string()),
            replaced: false,
        })?;
        let mut reader = Self {
            live,
            region: None,
            memory_limit: policy.memory_limit,
            call_limit: policy.call_limit,
            first_reset: None,
        };
        reader.read_hello().map(|()| reader)
    }

    fn read_hello(&mut self) -> Result<(), NotStarted> {
        let mut clock = Clock::start(&self.live, START_LIMIT);
        let hello = self
            .live
            .read_magic(&protocol::MAGIC)
            .and_then(|()| self.read_message());
        clock.stop(&self.live);
        let error = match hello {
            Ok(ReaderMessage::Hello {
                wire,
                version,
                memory_limit,
            }) => {
                if wire == READER_WIRE_VERSION
                    && version == env!("CARGO_PKG_VERSION")
                    && memory_limit == self.memory_limit
                {
                    return Ok(());
                }
                return Err(NotStarted {
                    error: not_started(&format!(
                        "it is another version ({version}, protocol {wire}); this host is {} and \
                         speaks protocol {READER_WIRE_VERSION}",
                        env!("CARGO_PKG_VERSION")
                    )),
                    replaced: true,
                });
            }
            Ok(_) => out_of_turn(),
            Err(error) => error,
        };
        let error = match end_of(&self.live, &error, self.memory_limit, START_LIMIT) {
            ExtensionError::Cancelled => ExtensionError::Cancelled,
            other => not_started(&other.to_string()),
        };
        Err(NotStarted {
            error,
            replaced: false,
        })
    }

    fn read_message(&mut self) -> Result<ReaderMessage, WireError> {
        let frame = self.live.read(MAX_MESSAGE_BYTES)?;
        if frame.tag != tag::MESSAGE {
            return Err(out_of_turn());
        }
        protocol::parse_reader(&frame.payload)
    }

    fn write(&mut self, message: &HostMessage) -> Result<(), WireError> {
        let payload =
            serde_json::to_vec(message).map_err(|error| WireError::Io(error.to_string()))?;
        self.live.write(tag::MESSAGE, &[&payload], None)
    }

    fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), WireError> {
        bytes
            .chunks(MAX_PART_BYTES)
            .try_for_each(|part| self.live.write(tag::BYTES, &[part], None))
    }

    pub(crate) fn call(
        &mut self,
        message: impl FnOnce(u32) -> HostMessage,
        body: Option<&[u8]>,
        resolver: &dyn ResourceResolver,
        cancel: &CancelCheck,
    ) -> Result<Answer, ExtensionError> {
        self.call_within(message, body, resolver, cancel, self.call_limit)
    }

    fn call_within(
        &mut self,
        message: impl FnOnce(u32) -> HostMessage,
        body: Option<&[u8]>,
        resolver: &dyn ResourceResolver,
        cancel: &CancelCheck,
        limit: Duration,
    ) -> Result<Answer, ExtensionError> {
        self.live.watch_cancel(Arc::clone(cancel));
        let sequence = self.live.next_sequence();
        let answer = self
            .exchange(&Request {
                message: message(sequence),
                sequence,
                body,
                resolver,
                limit,
            })
            .map_err(|error| end_of(&self.live, &error, self.memory_limit, limit))?;
        if !self.live.unwatch() || cancel() {
            return Err(ExtensionError::Cancelled);
        }
        match answer.message {
            ReaderMessage::Failed { failure, .. } => Err(failure.into()),
            message => Ok(Answer { message, ..answer }),
        }
    }

    fn exchange(&mut self, request: &Request<'_>) -> Result<Answer, WireError> {
        let mut clock = Clock::start(&self.live, request.limit);
        self.write(&request.message)?;
        if let Some(body) = request.body {
            self.write_bytes(body)?;
        }
        let mut questions = 0;
        let mut regions = 0;
        loop {
            let message = self.read_message()?;
            match message {
                ReaderMessage::Need { locator } if questions < MAX_QUESTIONS => {
                    questions += 1;
                    clock.stop(&self.live);
                    let found = request.resolver.bytes(&locator);
                    clock = Clock::start(&self.live, clock.left);
                    match found {
                        Ok(bytes) => {
                            self.write(&HostMessage::Resource {
                                bytes: bytes.len() as u64,
                            })?;
                            self.write_bytes(&bytes)?;
                        }
                        Err(error) => self.write(&HostMessage::NoResource {
                            failure: Failure::from(&error),
                        })?,
                    }
                }
                ReaderMessage::NeedFonts { held } if questions < MAX_QUESTIONS => {
                    questions += 1;
                    clock.stop(&self.live);
                    let fonts = request.resolver.fonts();
                    let digest = digest_of(&fonts);
                    clock = Clock::start(&self.live, clock.left);
                    self.write_fonts(&fonts, digest, held.as_deref())?;
                }
                ReaderMessage::NeedRegion { bytes } if regions == 0 => {
                    regions += 1;
                    self.write_region(bytes)?;
                }
                message if sequence_of(&message) == Some(request.sequence) => {
                    let pixels = self.pixels(&message)?;
                    return Ok(Answer { message, pixels });
                }
                _ => return Err(out_of_turn()),
            }
        }
    }

    fn write_fonts(
        &mut self,
        fonts: &[Arc<[u8]>],
        digest: String,
        held: Option<&str>,
    ) -> Result<(), WireError> {
        if held == Some(digest.as_str()) {
            return self.write(&HostMessage::SameFonts);
        }
        self.write(&HostMessage::Fonts {
            lengths: fonts.iter().map(|font| font.len() as u64).collect(),
            digest,
        })?;
        fonts.iter().try_for_each(|font| self.write_bytes(font))
    }

    fn write_region(&mut self, bytes: u64) -> Result<(), WireError> {
        self.region = None;
        let made = usize::try_from(bytes)
            .map_err(std::io::Error::other)
            .and_then(WorkerRegion::create)
            .and_then(|region| {
                let payload = self.live.region_payload(&region)?;
                Ok((region, payload))
            });
        match made {
            Ok((region, payload)) => {
                self.live.write(tag::REGION, &[&payload], Some(&region))?;
                self.region = Some(region);
                Ok(())
            }
            Err(error) => {
                alpha2_os::diagnostic!("reader: no shared memory for its pictures: {error}");
                self.write(&HostMessage::NoRegion)
            }
        }
    }

    fn pixels(&mut self, message: &ReaderMessage) -> Result<Option<Arc<[u8]>>, WireError> {
        let ReaderMessage::Drawn { place, .. } = message else {
            return Ok(None);
        };
        match *place {
            Place::Same => Ok(None),
            Place::Region { offset, length } => {
                let outside = || WireError::Malformed("a picture outside the memory".to_owned());
                let (Ok(offset), Ok(length)) = (usize::try_from(offset), usize::try_from(length))
                else {
                    return Err(outside());
                };
                let region = self.region.as_ref().ok_or_else(outside)?;
                region.read(offset, length).map(Some).map_err(|_| outside())
            }
            Place::Stream { length } => {
                let length = usize::try_from(length).map_err(|_| out_of_turn())?;
                let mut bytes = Vec::with_capacity(length);
                while bytes.len() < length {
                    let part = self.live.read((length - bytes.len()).min(MAX_PART_BYTES))?;
                    if part.tag != tag::BYTES || part.payload.is_empty() {
                        return Err(out_of_turn());
                    }
                    bytes.extend_from_slice(&part.payload);
                }
                Ok(Some(bytes.into()))
            }
        }
    }

    pub(crate) fn reset(&mut self) -> bool {
        self.region = None;
        let closed = self.call_within(
            |sequence| HostMessage::Reset { sequence },
            None,
            &NoResources,
            &never(),
            RESET_LIMIT,
        );
        let Ok(Answer {
            message: ReaderMessage::Closed { live, .. },
            ..
        }) = closed
        else {
            return false;
        };
        let first = *self.first_reset.get_or_insert(live);
        live <= first.saturating_add(GROWTH_LIMIT)
    }
}

fn digest_of(fonts: &[Arc<[u8]>]) -> String {
    let mut digest = Sha256::new();
    for font in fonts {
        digest.update((font.len() as u64).to_le_bytes());
        digest.update(font);
    }
    digest
        .finalize()
        .iter()
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

pub(crate) fn wrong_answer() -> ExtensionError {
    ExtensionError::Reader {
        end: alpha2_extensions::ReaderEnd::Crashed {
            signal: None,
            exit: None,
        },
        message: "the process that reads it broke the protocol: another answer".to_owned(),
    }
}

/// Opens sources and checks fonts in reader processes. Clones share the processes.
#[derive(Clone)]
pub struct ReaderClient {
    pool: Arc<Pool>,
    registry: Arc<Registry>,
}

impl ReaderClient {
    /// The most processes at once. Past it a source between two calls gives its process up, and
    /// starts again from its bytes when it is shown.
    pub const MAX_READERS: usize = crate::pool::MAX_READERS;

    /// Starts no process yet.
    #[must_use]
    pub fn new(policy: ReaderPolicy) -> Self {
        Self {
            pool: Arc::new(Pool::new(policy)),
            registry: Arc::new(Registry::with_defaults()),
        }
    }

    /// Whether a reader was of another version than this host, whose file was replaced.
    #[must_use]
    pub fn is_replaced(&self) -> bool {
        self.pool.is_replaced()
    }

    /// Ends the idle readers and keeps none from now on.
    pub fn shutdown(&self) {
        self.pool.shutdown();
    }

    /// How many processes wait for their next source.
    #[must_use]
    pub fn idle_count(&self) -> usize {
        self.pool.idle_count()
    }

    fn ask(
        &self,
        message: impl FnOnce(u32) -> HostMessage,
        body: &[u8],
    ) -> Result<ReaderMessage, ExtensionError> {
        let cancel = current_cancel();
        let mut lease = Lease::take(&self.pool, &cancel)?;
        let answer = lease
            .reader()?
            .call(message, Some(body), &NoResources, &cancel);
        lease.settle(answer.as_ref().err());
        answer.map(|answer| answer.message)
    }

    /// Why the font file `bytes` cannot be used, or `None` when every face of it can.
    ///
    /// # Errors
    /// [`ExtensionError::Reader`] when the reader ended over it, or
    /// [`ExtensionError::Cancelled`].
    pub fn check_font(&self, bytes: &Arc<[u8]>) -> Result<Option<FontRefusal>, ExtensionError> {
        let length = bytes.len() as u64;
        match self.ask(
            |sequence| HostMessage::Font {
                sequence,
                bytes: length,
            },
            bytes,
        )? {
            ReaderMessage::FontRead { refusal, .. } => Ok(refusal),
            _ => Err(wrong_answer()),
        }
    }
}

impl SourceOpener for ReaderClient {
    fn supports(&self, source: &ProviderSource) -> bool {
        self.registry.supports(source)
    }

    fn probe(&self, bytes: &Arc<[u8]>) -> Option<Result<ProbeReport, ExtensionError>> {
        let length = bytes.len() as u64;
        self.ask(
            |sequence| HostMessage::Probe {
                sequence,
                bytes: length,
            },
            bytes,
        )
        .and_then(|answer| match answer {
            ReaderMessage::Probed { report, .. } => Ok(report),
            _ => Err(wrong_answer()),
        })
        .transpose()
    }

    fn open(&self, open: OpenSource<'_>) -> Result<Box<dyn VisualSource>, ExtensionError> {
        ReaderSource::open(&self.pool, open).map(|source| Box::new(source) as Box<dyn VisualSource>)
    }
}
