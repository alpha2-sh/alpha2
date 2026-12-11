//! Runs a native plugin in a worker process, optionally reusing idle workers through a
//! [`WorkerPool`].

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use alpha2_engine::extract::AudioInput;
use alpha2_media::CancelToken;
use alpha2_model::SuppliedFile;

use super::wire::{self, ChildMessage, Load, WireError, host};
use super::{
    CANCELLED, Call, Collected, FramePath, GpuPolicy, LogBudget, MAX_FAIL_BYTES, MAX_LOG_BYTES,
    OutputCap, PluginError, Transport, WorkerCommand, bounded_text, codes,
};

const WATCH_INTERVAL: Duration = Duration::from_millis(50);
const REAP_POLL: Duration = Duration::from_millis(10);
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

/// Default maximum number of idle plugin workers kept in a [`WorkerPool`].
pub const DEFAULT_MAX_IDLE_WORKERS: usize = 2;
/// Default duration an idle plugin worker stays in a [`WorkerPool`] before eviction.
pub const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(60);

#[cfg(unix)]
type WorkerInput = std::os::unix::net::UnixStream;
#[cfg(unix)]
type WorkerOutput = std::os::unix::net::UnixStream;
#[cfg(not(unix))]
type WorkerInput = std::process::ChildStdin;
#[cfg(not(unix))]
type WorkerOutput = std::process::ChildStdout;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Killed {
    Cancelled,
    Deadline,
    Wire,
}

/// What the call thread and the watcher share.
struct Watch {
    /// The worker until it is reaped.
    child: Option<Child>,
    job: Option<alpha2_os::KillOnCloseJob>,
    cancel: Option<CancelToken>,
    /// When the running exchange must have ended.
    ends: Option<Instant>,
    killed: Option<Killed>,
    done: bool,
}

impl Watch {
    /// Reaps the worker once it has ended, after killing what it left in its process tree.
    fn reap_ended(&mut self) -> Option<ExitStatus> {
        let child = self.child.as_mut()?;
        if !alpha2_os::child_exited(child).unwrap_or(true) {
            return None;
        }
        let _ = alpha2_os::kill_process_tree(child);
        let status = child.wait().ok();
        self.child = None;
        self.job = None;
        status
    }

    fn kill(&mut self, why: Killed) {
        if self.killed.is_none() {
            self.killed = Some(why);
        }
        if let Some(child) = self.child.as_mut() {
            let _ = alpha2_os::kill_process_tree(child);
        }
        self.job = None;
    }
}

fn join_job(child: &mut Child) -> Result<alpha2_os::KillOnCloseJob, PluginError> {
    alpha2_os::KillOnCloseJob::new()
        .and_then(|job| job.assign(child).map(|()| job))
        .map_err(|error| {
            let _ = alpha2_os::kill_process_tree(child);
            let _ = child.wait();
            PluginError::new(
                codes::LOAD_FAILED,
                format!("the plugin worker could not join its kill-on-close job: {error}"),
            )
        })
}

struct Shared {
    watch: Mutex<Watch>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Watch> {
        self.watch.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn watcher(shared: &Shared) {
    let mut watch = shared.lock();
    while !watch.done {
        if watch.killed.is_none() {
            if watch.cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                watch.kill(Killed::Cancelled);
            } else if watch.ends.is_some_and(|ends| Instant::now() >= ends) {
                watch.kill(Killed::Deadline);
            }
        }
        watch = if watch.cancel.is_some() || watch.ends.is_some() {
            shared
                .wake
                .wait_timeout(watch, WATCH_INTERVAL)
                .unwrap_or_else(PoisonError::into_inner)
                .0
        } else {
            shared
                .wake
                .wait(watch)
                .unwrap_or_else(PoisonError::into_inner)
        };
    }
}

/// Writes the worker's standard error as plugin diagnostics under the run's log budget, line by
/// line; past the budget it reads on and drops.
fn drain_errors(stream: impl Read, log: &Mutex<LogBudget>) {
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        let (consumed, ended) = match reader.fill_buf() {
            Ok([]) | Err(_) => break,
            Ok(available) => {
                let newline = available.iter().position(|byte| *byte == b'\n');
                let take = newline.map_or(available.len(), |at| at + 1);
                let room = (MAX_LOG_BYTES + 1).saturating_sub(line.len());
                line.extend_from_slice(&available[..take.min(room)]);
                (take, newline.is_some())
            }
        };
        reader.consume(consumed);
        if ended {
            write_line(log, &line);
            line.clear();
        }
    }
    if !line.is_empty() {
        write_line(log, &line);
    }
}

fn write_line(log: &Mutex<LogBudget>, line: &[u8]) {
    let text = line.strip_suffix(b"\n").unwrap_or(line);
    let text = text.strip_suffix(b"\r").unwrap_or(text);
    log.lock().unwrap_or_else(PoisonError::into_inner).log(text);
}

/// The details and message of a worker that ended without its reply.
fn crash(status: Option<ExitStatus>) -> PluginError {
    let mut details = serde_json::Map::new();
    #[cfg(unix)]
    let signal = {
        use std::os::unix::process::ExitStatusExt;
        status.and_then(|status| status.signal())
    };
    #[cfg(not(unix))]
    let signal: Option<i32> = None;
    let message = match (signal, status.and_then(|status| status.code())) {
        (Some(signal), _) => {
            details.insert("signal".to_owned(), signal.into());
            if signal == 9 {
                "the plugin process was killed (signal 9), possibly for running out of memory"
                    .to_owned()
            } else {
                format!("the plugin process crashed (signal {signal})")
            }
        }
        (None, Some(code)) if cfg!(windows) => {
            let code = code.cast_unsigned();
            details.insert("exit".to_owned(), code.into());
            format!("the plugin process ended without its reply (exit code {code:#010x})")
        }
        (None, Some(code)) => {
            details.insert("exit".to_owned(), code.into());
            format!("the plugin process ended without its reply (exit code {code})")
        }
        (None, None) => "the plugin process ended without its reply".to_owned(),
    };
    PluginError::new(codes::TRAPPED, message).with_details(details)
}

fn wire_violation(what: &str) -> PluginError {
    let mut details = serde_json::Map::new();
    details.insert("wire".to_owned(), what.into());
    PluginError::new(
        codes::TRAPPED,
        format!("the plugin process broke the wire: {what}"),
    )
    .with_details(details)
}

#[cfg(unix)]
type Channel = (WorkerInput, WorkerOutput);

#[cfg(not(unix))]
struct Channel;

#[cfg(unix)]
fn open_channel(spawn: &mut Command) -> std::io::Result<Channel> {
    use std::os::fd::OwnedFd;
    let (host, worker) = std::os::unix::net::UnixStream::pair()?;
    spawn
        .stdin(Stdio::from(OwnedFd::from(worker.try_clone()?)))
        .stdout(Stdio::from(OwnedFd::from(worker)));
    Ok((host.try_clone()?, host))
}

#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "the socket pair of Unix may fail")]
fn open_channel(spawn: &mut Command) -> std::io::Result<Channel> {
    spawn.stdin(Stdio::piped()).stdout(Stdio::piped());
    Ok(Channel)
}

#[cfg(unix)]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the pipes of other platforms may be missing"
)]
const fn channel_ends(channel: Channel, _child: &mut Child) -> Option<(WorkerInput, WorkerOutput)> {
    Some(channel)
}

#[cfg(not(unix))]
fn channel_ends(_channel: Channel, child: &mut Child) -> Option<(WorkerInput, WorkerOutput)> {
    Some((child.stdin.take()?, child.stdout.take()?))
}

#[derive(Debug)]
pub(super) enum Frames {
    Unmade,
    Shared(alpha2_os::SharedRegion),
    Pipe,
}

fn write_request(
    input: &mut WorkerInput,
    tag: u8,
    parts: &[&[u8]],
    region: Option<&alpha2_os::SharedRegion>,
) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(region) = region {
        let mut frame = Vec::new();
        wire::write_frame(&mut frame, tag, parts)?;
        return alpha2_os::write_with_descriptor(input, &frame, region.descriptor());
    }
    #[cfg(not(unix))]
    let _ = region;
    wire::write_frame(input, tag, parts)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct PoolKey {
    pub(super) artifact_sha256: String,
    pub(super) gpu_policy: GpuPolicy,
    pub(super) call_deadline: Duration,
    pub(super) command: WorkerCommand,
}

struct LiveWorker {
    shared: Arc<Shared>,
    input: Option<WorkerInput>,
    output: BufReader<WorkerOutput>,
    sequence: u32,
    log: Arc<Mutex<LogBudget>>,
}

impl LiveWorker {
    fn is_alive(&self) -> bool {
        let mut watch = self.shared.lock();
        if watch.killed.is_some() || watch.done {
            return false;
        }
        match watch.child.as_mut() {
            Some(child) => matches!(alpha2_os::child_exited(child), Ok(false)),
            None => false,
        }
    }

    fn terminate_sync(mut self) {
        if let Some(mut input) = self.input.take() {
            let _ = wire::write_frame(&mut input, host::SHUTDOWN, &[]);
            drop(input);
        }
        let (child, job, killed) = {
            let mut watch = self.shared.lock();
            watch.done = true;
            watch.cancel = None;
            watch.ends = None;
            (watch.child.take(), watch.job.take(), watch.killed.is_some())
        };
        self.shared.wake.notify_all();
        if let Some(mut child) = child {
            reap(&mut child, job, !killed);
        }
    }
}

impl Drop for LiveWorker {
    fn drop(&mut self) {
        if let Some(mut input) = self.input.take() {
            let _ = wire::write_frame(&mut input, host::SHUTDOWN, &[]);
            drop(input);
        }
        let (child, _job) = {
            let mut watch = self.shared.lock();
            watch.done = true;
            watch.cancel = None;
            watch.ends = None;
            (watch.child.take(), watch.job.take())
        };
        self.shared.wake.notify_all();
        if let Some(mut child) = child {
            let _ = alpha2_os::kill_process_tree(&mut child);
            let _ = child.wait();
        }
    }
}

struct IdleEntry {
    key: PoolKey,
    worker: LiveWorker,
    parked_at: Instant,
}

struct PoolEntries {
    shut_down: bool,
    idle: VecDeque<IdleEntry>,
}

struct PoolState {
    max_idle: usize,
    idle_ttl: Duration,
    entries: Mutex<PoolEntries>,
    wake: Condvar,
}

struct PoolInner {
    state: Arc<PoolState>,
    reaper: Mutex<Option<JoinHandle<()>>>,
}

impl PoolInner {
    fn shutdown(&self) {
        let drained = {
            let mut entries = self
                .state
                .entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            entries.shut_down = true;
            std::mem::take(&mut entries.idle)
        };
        self.state.wake.notify_all();
        for entry in drained {
            entry.worker.terminate_sync();
        }
        if let Some(handle) = self
            .reaper
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for PoolInner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_pool_reaper(state: &PoolState) {
    let mut entries = state.entries.lock().unwrap_or_else(PoisonError::into_inner);
    loop {
        if entries.shut_down {
            break;
        }
        let now = Instant::now();
        let mut expired = Vec::new();
        while let Some(front) = entries.idle.front() {
            if now.saturating_duration_since(front.parked_at) >= state.idle_ttl {
                if let Some(entry) = entries.idle.pop_front() {
                    expired.push(entry.worker);
                }
            } else {
                break;
            }
        }
        if !expired.is_empty() {
            drop(entries);
            for worker in expired {
                worker.terminate_sync();
            }
            entries = state.entries.lock().unwrap_or_else(PoisonError::into_inner);
            continue;
        }
        let wait = entries.idle.front().map(|front| {
            state
                .idle_ttl
                .saturating_sub(now.saturating_duration_since(front.parked_at))
        });
        entries = match wait {
            Some(duration) => {
                state
                    .wake
                    .wait_timeout(entries, duration.max(Duration::from_millis(1)))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => state
                .wake
                .wait(entries)
                .unwrap_or_else(PoisonError::into_inner),
        };
    }
}

/// Bounded pool of idle native plugin worker processes reused across runs.
#[derive(Clone)]
pub struct WorkerPool {
    inner: Arc<PoolInner>,
}

impl WorkerPool {
    /// Default maximum number of idle workers kept in the pool.
    pub const DEFAULT_MAX_IDLE_WORKERS: usize = DEFAULT_MAX_IDLE_WORKERS;
    /// Default duration an idle worker stays alive before eviction.
    pub const DEFAULT_IDLE_TTL: Duration = DEFAULT_IDLE_TTL;

    /// Creates a pool with [`DEFAULT_MAX_IDLE_WORKERS`] capacity and [`DEFAULT_IDLE_TTL`] TTL.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(DEFAULT_MAX_IDLE_WORKERS, DEFAULT_IDLE_TTL)
    }

    /// Creates a pool retaining at most `max_idle` idle workers for up to `idle_ttl`.
    #[must_use]
    pub fn with_config(max_idle: usize, idle_ttl: Duration) -> Self {
        let state = Arc::new(PoolState {
            max_idle,
            idle_ttl,
            entries: Mutex::new(PoolEntries {
                shut_down: false,
                idle: VecDeque::new(),
            }),
            wake: Condvar::new(),
        });
        let reaper = if max_idle > 0 && !idle_ttl.is_zero() {
            let watched = Arc::clone(&state);
            std::thread::Builder::new()
                .name("alpha2-plugin-pool-reaper".to_owned())
                .spawn(move || run_pool_reaper(&watched))
                .ok()
        } else {
            None
        };
        Self {
            inner: Arc::new(PoolInner {
                state,
                reaper: Mutex::new(reaper),
            }),
        }
    }

    /// Stops and reaps every idle worker immediately and halts the reaper thread; idempotent.
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }

    /// Number of idle workers currently parked in the pool.
    #[must_use]
    pub fn idle_count(&self) -> usize {
        self.inner
            .state
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .idle
            .len()
    }

    fn is_shut_down(&self) -> bool {
        self.inner
            .state
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .shut_down
    }

    fn take(&self, key: &PoolKey) -> Option<LiveWorker> {
        let mut stale = Vec::new();
        let found = {
            let mut entries = self
                .inner
                .state
                .entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if entries.shut_down {
                return None;
            }
            let now = Instant::now();
            let mut matched = None;
            while let Some(index) = entries.idle.iter().rposition(|entry| entry.key == *key) {
                let Some(entry) = entries.idle.remove(index) else {
                    break;
                };
                let expired =
                    now.saturating_duration_since(entry.parked_at) >= self.inner.state.idle_ttl;
                if !expired && entry.worker.is_alive() {
                    matched = Some(entry.worker);
                    break;
                }
                stale.push(entry.worker);
            }
            matched
        };
        for worker in stale {
            worker.terminate_sync();
        }
        found
    }

    fn put(&self, key: PoolKey, worker: LiveWorker) {
        let evicted = {
            let mut entries = self
                .inner
                .state
                .entries
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if entries.shut_down
                || self.inner.state.max_idle == 0
                || self.inner.state.idle_ttl.is_zero()
            {
                drop(entries);
                worker.terminate_sync();
                return;
            }
            let mut evicted = Vec::new();
            while entries.idle.len() >= self.inner.state.max_idle {
                if let Some(oldest) = entries.idle.pop_front() {
                    evicted.push(oldest.worker);
                }
            }
            entries.idle.push_back(IdleEntry {
                key,
                worker,
                parked_at: Instant::now(),
            });
            self.inner.state.wake.notify_all();
            evicted
        };
        for worker in evicted {
            worker.terminate_sync();
        }
    }
}

impl Default for WorkerPool {
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for WorkerPool {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for WorkerPool {}

impl fmt::Debug for WorkerPool {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries = self
            .inner
            .state
            .entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        formatter
            .debug_struct("WorkerPool")
            .field("max_idle", &self.inner.state.max_idle)
            .field("idle_ttl", &self.inner.state.idle_ttl)
            .field("idle_count", &entries.idle.len())
            .field("shut_down", &entries.shut_down)
            .finish()
    }
}

/// A native plugin in a worker process.
pub(super) struct ProcessTransport {
    worker: Option<LiveWorker>,
    deadline: Duration,
    collected: Collected,
    caps: Vec<OutputCap>,
    /// The supplied files the worker may report, by name, with their enumerated lengths.
    readable: BTreeMap<String, u64>,
    /// The supplied files the worker reported, by name.
    read: BTreeMap<String, SuppliedFile>,
    /// Why the worker can take no further request.
    broken: Option<PluginError>,
    pub(super) frames: Frames,
    placed: Option<usize>,
    pub(super) make_region: fn(usize) -> std::io::Result<alpha2_os::SharedRegion>,
    pool: Option<(WorkerPool, PoolKey)>,
    end_clean: bool,
    tainted: bool,
}

impl ProcessTransport {
    pub(super) fn checkout(
        pool: WorkerPool,
        key: PoolKey,
        cancel: &CancelToken,
    ) -> Result<Self, PluginError> {
        if let Some(worker) = pool.take(&key) {
            {
                let mut watch = worker.shared.lock();
                watch.cancel = Some(cancel.clone());
                watch.ends = None;
            }
            worker.shared.wake.notify_all();
            *worker.log.lock().unwrap_or_else(PoisonError::into_inner) = LogBudget::default();
            let frames = match key.command.frames {
                FramePath::Shared => Frames::Unmade,
                FramePath::Pipe => Frames::Pipe,
            };
            let deadline = key.call_deadline;
            return Ok(Self {
                worker: Some(worker),
                deadline,
                collected: Collected::default(),
                caps: Vec::new(),
                readable: BTreeMap::new(),
                read: BTreeMap::new(),
                broken: None,
                frames,
                placed: None,
                make_region: alpha2_os::SharedRegion::create,
                pool: Some((pool, key)),
                end_clean: false,
                tainted: false,
            });
        }
        let mut transport = Self::spawn(&key.command, cancel, key.call_deadline)?;
        transport.pool = Some((pool, key));
        Ok(transport)
    }

    /// Starts a worker with `command` and waits for its `hello`.
    ///
    /// # Errors
    /// `PLUGIN_LOAD_FAILED` when it does not start or is another build, `PLUGIN_TRAPPED` when it
    /// ends or breaks the wire before its `hello`, `PLUGIN_LIMIT` when it does not answer within
    /// `deadline`, `CANCELLED` once `cancel` is set.
    pub(super) fn spawn(
        command: &WorkerCommand,
        cancel: &CancelToken,
        deadline: Duration,
    ) -> Result<Self, PluginError> {
        let failed = |why: String| PluginError::new(codes::LOAD_FAILED, why);
        let mut spawn = Command::new(&command.program);
        spawn
            .args(&command.args)
            .envs(command.envs.iter().map(|(key, value)| (key, value)))
            .stderr(Stdio::piped());
        alpha2_os::own_process_tree(&mut spawn);
        let channel = open_channel(&mut spawn)
            .map_err(|error| failed(format!("the plugin worker's channel: {error}")))?;
        let spawned = spawn.spawn();
        drop(spawn);
        let mut child = spawned.map_err(|error| {
            failed(format!(
                "the plugin worker {} did not start: {error}",
                command.program.display()
            ))
        })?;
        let job = join_job(&mut child)?;
        let (Some((input, output)), Some(errors)) =
            (channel_ends(channel, &mut child), child.stderr.take())
        else {
            let _ = alpha2_os::kill_process_tree(&mut child);
            let _ = child.wait();
            return Err(failed("the plugin worker has no pipes".to_owned()));
        };
        let log = Arc::new(Mutex::new(LogBudget::default()));
        let shared = Arc::new(Shared {
            watch: Mutex::new(Watch {
                child: Some(child),
                job: Some(job),
                cancel: Some(cancel.clone()),
                ends: None,
                killed: None,
                done: false,
            }),
            wake: Condvar::new(),
        });
        let errors_log = Arc::clone(&log);
        let started = std::thread::Builder::new()
            .name("alpha2-plugin-stderr".to_owned())
            .spawn(move || drain_errors(errors, &errors_log))
            .and_then(|_| {
                let watched = Arc::clone(&shared);
                std::thread::Builder::new()
                    .name("alpha2-plugin-watch".to_owned())
                    .spawn(move || watcher(&watched))
            });
        let mut transport = Self {
            worker: Some(LiveWorker {
                shared,
                input: Some(input),
                output: BufReader::new(output),
                sequence: 0,
                log,
            }),
            deadline,
            collected: Collected::default(),
            caps: Vec::new(),
            readable: BTreeMap::new(),
            read: BTreeMap::new(),
            broken: None,
            frames: match command.frames {
                FramePath::Shared => Frames::Unmade,
                FramePath::Pipe => Frames::Pipe,
            },
            placed: None,
            make_region: alpha2_os::SharedRegion::create,
            pool: None,
            end_clean: false,
            tainted: false,
        };
        if let Err(error) = started {
            if let Some(worker) = &transport.worker {
                worker.shared.lock().kill(Killed::Wire);
            }
            return Err(failed(format!("the plugin worker's threads: {error}")));
        }
        transport.read_hello()?;
        Ok(transport)
    }

    fn read_hello(&mut self) -> Result<(), PluginError> {
        let failed = |why: String| PluginError::new(codes::LOAD_FAILED, why);
        self.arm(self.deadline);
        let hello = self.worker.as_mut().map_or_else(
            || Err(WireError::Closed { clean: true }),
            |worker| {
                wire::skip_to_magic(&mut worker.output)
                    .and_then(|()| {
                        wire::read_frame(&mut worker.output, wire::MAX_CHILD_FRAME_BYTES)
                    })
                    .and_then(wire::parse_child)
            },
        );
        self.disarm();
        match hello {
            Ok(ChildMessage::Hello(hello))
                if hello.wire == wire::WIRE_VERSION
                    && hello.host_core == env!("CARGO_PKG_VERSION") =>
            {
                Ok(())
            }
            Ok(ChildMessage::Hello(hello)) => {
                if let Some(worker) = &self.worker {
                    worker.shared.lock().kill(Killed::Wire);
                }
                Err(failed(format!(
                    "the plugin worker is another build (wire {}, alpha2-host-plugins {}); this \
                     host speaks wire {} as alpha2-host-plugins {}",
                    hello.wire,
                    hello.host_core,
                    wire::WIRE_VERSION,
                    env!("CARGO_PKG_VERSION")
                )))
            }
            Ok(_) => Err(self.violation("a first frame that is not hello")),
            Err(error) => Err(self.ended(&error, self.deadline)),
        }
    }

    /// Asks the worker to load the plugin.
    ///
    /// # Errors
    /// The worker's load failure, or why the worker failed.
    pub(super) fn load(&mut self, load: &Load, caps: Vec<OutputCap>) -> Result<(), PluginError> {
        self.readable = load.resources.supplied_lengths();
        self.caps = caps;
        let payload = serde_json::to_vec(load).map_err(|error| {
            self.discard();
            PluginError::new(
                codes::LOAD_FAILED,
                format!("the plugin's files cannot be named to its worker: {error}"),
            )
        })?;
        let outcome = match self.request(host::LOAD, &[&payload]) {
            Ok(ChildMessage::Loaded { .. }) => Ok(()),
            Ok(ChildMessage::LoadFailed { failure, .. }) => {
                match failure.into_error().filter(|error| {
                    [
                        codes::LOAD_FAILED,
                        codes::ABI_UNSUPPORTED,
                        codes::HASH_MISMATCH,
                    ]
                    .contains(&error.code)
                }) {
                    Some(error) => Err(error),
                    None => Err(self.violation("a load failure with another code")),
                }
            }
            Ok(_) => Err(self.violation("another reply to load")),
            Err(error) => Err(error),
        };
        if outcome.is_err() {
            self.discard();
        }
        outcome
    }

    fn arm(&self, deadline: Duration) {
        if let Some(worker) = &self.worker {
            let ends = Instant::now().checked_add(deadline);
            worker.shared.lock().ends = ends;
            worker.shared.wake.notify_all();
        }
    }

    fn disarm(&self) {
        if let Some(worker) = &self.worker {
            worker.shared.lock().ends = None;
        }
    }

    /// Kills the worker for breaking the wire.
    fn violation(&mut self, what: &str) -> PluginError {
        if let Some(worker) = &self.worker {
            worker.shared.lock().kill(Killed::Wire);
        }
        let error = wire_violation(what);
        self.broken = Some(error.clone());
        error
    }

    /// Why the worker's pipe failed: a cancel, the deadline, a broken frame or the worker's end.
    fn ended(&mut self, error: &WireError, deadline: Duration) -> PluginError {
        if matches!(error, WireError::Oversized(_) | WireError::Malformed(_)) {
            return self.violation(&error.to_string());
        }
        let killed_first = self
            .worker
            .as_ref()
            .and_then(|worker| worker.shared.lock().killed);
        let status = match killed_first {
            Some(_) => None,
            None => self.exit_status(),
        };
        let killed = self
            .worker
            .as_ref()
            .and_then(|worker| worker.shared.lock().killed);
        let failure = match killed {
            Some(Killed::Cancelled) => PluginError::new(CANCELLED, "the extraction was cancelled"),
            Some(Killed::Deadline) => PluginError::new(
                codes::LIMIT,
                format!("a plugin call ran longer than {} ms", deadline.as_millis()),
            ),
            Some(Killed::Wire) => self
                .broken
                .clone()
                .unwrap_or_else(|| wire_violation(&error.to_string())),
            None if status.is_none() => {
                if let Some(worker) = &self.worker {
                    worker.shared.lock().kill(Killed::Wire);
                }
                wire_violation(&format!("{error} while the worker lives"))
            }
            None => crash(status),
        };
        self.broken = Some(failure.clone());
        failure
    }

    /// The worker's exit status once it ends within the grace period; `None` while it lives.
    fn exit_status(&self) -> Option<ExitStatus> {
        let worker = self.worker.as_ref()?;
        let asked = Instant::now();
        loop {
            {
                let mut watch = worker.shared.lock();
                if watch.child.is_none() || watch.killed.is_some() {
                    return None;
                }
                if let Some(status) = watch.reap_ended() {
                    return Some(status);
                }
            }
            if asked.elapsed() >= SHUTDOWN_GRACE {
                return None;
            }
            std::thread::sleep(REAP_POLL);
        }
    }

    /// Sends a request and reads the worker's frames until the reply that ends it.
    fn request(&mut self, tag: u8, parts: &[&[u8]]) -> Result<ChildMessage, PluginError> {
        self.exchange(tag, parts, None, self.deadline)
    }

    fn request_with_deadline(
        &mut self,
        tag: u8,
        parts: &[&[u8]],
        deadline: Duration,
    ) -> Result<ChildMessage, PluginError> {
        self.exchange(tag, parts, None, deadline)
    }

    fn exchange(
        &mut self,
        tag: u8,
        parts: &[&[u8]],
        region: Option<&alpha2_os::SharedRegion>,
        deadline: Duration,
    ) -> Result<ChildMessage, PluginError> {
        if let Some(broken) = &self.broken {
            return Err(broken.clone());
        }
        let Some(expected_seq) = self.worker.as_mut().map(|worker| {
            worker.sequence = worker.sequence.wrapping_add(1);
            worker.sequence
        }) else {
            return Err(wire_violation("the worker has ended"));
        };
        self.collected = Collected::default();
        let mut latched: Option<PluginError> = None;
        self.arm(deadline);
        let written = match self
            .worker
            .as_mut()
            .and_then(|worker| worker.input.as_mut())
        {
            Some(input) => write_request(input, tag, parts, region)
                .map_err(|error| WireError::Io(error.to_string())),
            None => Err(WireError::Closed { clean: true }),
        };
        let reply = written.and_then(|()| {
            loop {
                let message = {
                    let Some(worker) = self.worker.as_mut() else {
                        break Err(WireError::Closed { clean: true });
                    };
                    match wire::read_frame(&mut worker.output, wire::MAX_CHILD_FRAME_BYTES)
                        .and_then(wire::parse_child)
                    {
                        Ok(message) => message,
                        Err(error) => break Err(error),
                    }
                };
                if let Some(sequence) = message.sequence() {
                    if sequence != expected_seq {
                        break Err(WireError::Malformed(format!(
                            "a reply to request {sequence} while request {expected_seq} runs"
                        )));
                    }
                    break Ok(message);
                }
                if let Err(what) = self.take(message, &mut latched) {
                    break Err(WireError::Malformed(what));
                }
            }
        });
        self.disarm();
        match reply {
            Ok(ChildMessage::Returned { status, fail, .. }) => {
                if let Some(error) = latched {
                    self.collected = Collected::default();
                    return Err(error);
                }
                self.collected.failure = fail.map(|fail| bounded_text(&fail, MAX_FAIL_BYTES));
                Ok(ChildMessage::Returned {
                    sequence: expected_seq,
                    status,
                    fail: None,
                })
            }
            Ok(reply) if latched.is_none() => Ok(reply),
            Ok(_) => Err(self.violation("a resource failure outside a call")),
            Err(error) => Err(self.ended(&error, deadline)),
        }
    }

    /// Takes a frame that does not end the request; why the wire does not allow it otherwise.
    fn take(
        &mut self,
        message: ChildMessage,
        latched: &mut Option<PluginError>,
    ) -> Result<(), String> {
        match message {
            ChildMessage::Log { text, .. } => {
                if let Some(worker) = &self.worker {
                    worker
                        .log
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .log(&text);
                }
            }
            ChildMessage::Records(batch) => {
                self.collected.emit(&batch, &self.caps);
            }
            ChildMessage::Refused(reason) => {
                if self.collected.refusal.is_none() {
                    self.collected.records.clear();
                    self.collected.refusal = Some(bounded_text(reason.as_bytes(), MAX_FAIL_BYTES));
                }
            }
            ChildMessage::ResourceRead(file) => {
                if self.readable.get(&file.name) != Some(&file.bytes)
                    || self.read.contains_key(&file.name)
                {
                    return Err(format!(
                        "a read of {} that the run does not supply as such",
                        file.name
                    ));
                }
                self.read.insert(file.name.clone(), file);
            }
            ChildMessage::ResourceFailed(failure) => {
                let error = failure
                    .into_error()
                    .ok_or_else(|| "a resource failure with an unknown code".to_owned())?;
                latched.get_or_insert(error);
            }
            ChildMessage::Hello(_) => return Err("a second hello".to_owned()),
            _ => return Err("a reply out of order".to_owned()),
        }
        Ok(())
    }

    fn call(&mut self, tag: u8, parts: &[&[u8]]) -> Call {
        self.end_clean = false;
        let outcome = match self
            .request(tag, parts)
            .map_err(PluginError::into_call_error)
        {
            Ok(ChildMessage::Returned { status, .. }) => self.collected.outcome(status),
            Ok(_) => Err(self.violation("another reply to a call").into_call_error()),
            Err(error) => Err(error),
        };
        if outcome.is_err() {
            self.discard_worker();
        }
        outcome
    }

    fn region_for(
        &mut self,
        len: usize,
    ) -> Result<Option<&mut alpha2_os::SharedRegion>, PluginError> {
        let fits = matches!(&self.frames, Frames::Shared(region) if region.len() >= len);
        if !fits && !matches!(self.frames, Frames::Pipe) {
            self.frames = match self.map_region(len)? {
                Ok(region) => Frames::Shared(region),
                Err(why) => {
                    alpha2_os::diagnostic!(
                        "plugin: video frames go through the worker's pipe for the rest of the \
                         run: {why}"
                    );
                    Frames::Pipe
                }
            };
        }
        Ok(match &mut self.frames {
            Frames::Shared(region) => Some(region),
            Frames::Unmade | Frames::Pipe => None,
        })
    }

    fn map_region(
        &mut self,
        len: usize,
    ) -> Result<Result<alpha2_os::SharedRegion, String>, PluginError> {
        let region = match (self.make_region)(len) {
            Ok(region) => region,
            Err(error) => return Ok(Err(format!("the memory cannot be made: {error}"))),
        };
        let length = u64::try_from(region.len())
            .unwrap_or(u64::MAX)
            .to_le_bytes();
        #[cfg(windows)]
        let handle = {
            let shared = match self.worker.as_ref().and_then(|worker| {
                worker
                    .shared
                    .lock()
                    .child
                    .as_ref()
                    .map(|child| region.share_with(child))
            }) {
                Some(shared) => shared,
                None => Err(std::io::Error::other("the worker has ended")),
            };
            match shared {
                Ok(handle) => handle.to_le_bytes(),
                Err(error) => return Ok(Err(format!("the memory cannot be shared: {error}"))),
            }
        };
        #[cfg(windows)]
        let parts: [&[u8]; 2] = [&length, &handle];
        #[cfg(not(windows))]
        let parts: [&[u8]; 1] = [&length];
        match self.exchange(host::REGION, &parts, Some(&region), self.deadline)? {
            ChildMessage::RegionMapped { .. } => Ok(Ok(region)),
            ChildMessage::RegionFailed { failure, .. } => Ok(Err(format!(
                "the worker cannot map the memory: {}",
                bounded_text(failure.message.as_bytes(), MAX_FAIL_BYTES)
            ))),
            _ => Err(self.violation("another reply to region")),
        }
    }

    #[cfg(test)]
    pub(super) fn pid(&self) -> Option<u32> {
        self.worker
            .as_ref()
            .and_then(|worker| worker.shared.lock().child.as_ref().map(Child::id))
    }

    fn reset_frame_state(&mut self) {
        self.frames = match self.frames {
            Frames::Pipe => Frames::Pipe,
            Frames::Unmade | Frames::Shared(_) => Frames::Unmade,
        };
        self.placed = None;
    }

    fn discard_worker(&mut self) {
        self.tainted = true;
        self.end_clean = false;
        self.pool = None;
        self.kill_and_reap();
    }

    fn kill_and_reap(&mut self) {
        self.reset_frame_state();
        if let Some(mut worker) = self.worker.take() {
            drop(worker.input.take());
            let (child, _job) = {
                let mut watch = worker.shared.lock();
                watch.done = true;
                watch.cancel = None;
                watch.ends = None;
                (watch.child.take(), watch.job.take())
            };
            worker.shared.wake.notify_all();
            if let Some(mut child) = child {
                let _ = alpha2_os::kill_process_tree(&mut child);
                let _ = child.wait();
            }
        }
    }

    fn try_return_to_pool(&mut self) -> bool {
        if !self.end_clean || self.tainted {
            return false;
        }
        let Some((pool, key)) = self.pool.take() else {
            return false;
        };
        if pool.is_shut_down() {
            return false;
        }
        self.frames = match key.command.frames {
            FramePath::Shared => Frames::Unmade,
            FramePath::Pipe => Frames::Pipe,
        };
        self.placed = None;
        let reset = self.request_with_deadline(host::RESET, &[], SHUTDOWN_GRACE);
        if matches!(reset, Ok(ChildMessage::ResetOk { .. }))
            && self.collected.refusal.is_none()
            && self.collected.records.is_empty()
            && let Some(worker) = self.worker.take()
        {
            let clean = {
                let mut watch = worker.shared.lock();
                watch.cancel = None;
                watch.ends = None;
                watch.killed.is_none() && !watch.done
            };
            worker.shared.wake.notify_all();
            if clean {
                *worker.log.lock().unwrap_or_else(PoisonError::into_inner) = LogBudget::default();
                pool.put(key, worker);
            } else {
                worker.terminate_sync();
            }
            return true;
        }
        self.kill_and_reap();
        true
    }

    /// Asks the worker to end and leaves it to a reaper thread, which kills it past a grace.
    fn finish(&mut self) {
        let Some(worker) = self.worker.as_mut() else {
            return;
        };
        let Some(mut input) = worker.input.take() else {
            return;
        };
        let _ = wire::write_frame(&mut input, host::SHUTDOWN, &[]);
        drop(input);
        let (child, job, killed) = {
            let mut watch = worker.shared.lock();
            watch.done = true;
            watch.cancel = None;
            watch.ends = None;
            (watch.child.take(), watch.job.take(), watch.killed.is_some())
        };
        worker.shared.wake.notify_all();
        let Some(child) = child else {
            return;
        };
        spawn_reaper(child, job, !killed, |run| {
            std::thread::Builder::new()
                .name("alpha2-plugin-reap".to_owned())
                .spawn(run)
                .map(|_| ())
        });
    }
}

pub(super) fn spawn_reaper(
    child: Child,
    job: Option<alpha2_os::KillOnCloseJob>,
    report: bool,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
) {
    let target = Arc::new(Mutex::new(Some((child, job))));
    let thread_target = Arc::clone(&target);
    let reaped = spawn(Box::new(move || {
        if let Some((mut child, job)) = thread_target
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            reap(&mut child, job, report);
        }
    }));
    if let Err(error) = reaped {
        alpha2_os::diagnostic!("plugin: the worker's reaper did not start: {error}");
        if let Some((mut child, _job)) =
            target.lock().unwrap_or_else(PoisonError::into_inner).take()
        {
            let _ = alpha2_os::kill_process_tree(&mut child);
            let _ = child.wait();
        }
    }
}

/// Waits for a worker asked to end, and kills it and what it started past the grace period. An
/// end other than the asked one is written as a diagnostic when `report`.
fn reap(child: &mut Child, _job: Option<alpha2_os::KillOnCloseJob>, report: bool) {
    let asked = Instant::now();
    loop {
        match alpha2_os::child_exited(child) {
            Ok(true) => {
                let _ = alpha2_os::kill_process_tree(child);
                match child.wait() {
                    Ok(status) if report && !status.success() => {
                        alpha2_os::diagnostic!(
                            "plugin: the worker ended with {status} after its last reply"
                        );
                    }
                    _ => {}
                }
                break;
            }
            Ok(false) if asked.elapsed() < SHUTDOWN_GRACE => std::thread::sleep(REAP_POLL),
            Ok(false) | Err(_) => {
                alpha2_os::diagnostic!(
                    "plugin: the worker did not end within {} ms of its last reply; killed",
                    SHUTDOWN_GRACE.as_millis()
                );
                let _ = alpha2_os::kill_process_tree(child);
                let _ = child.wait();
                break;
            }
        }
    }
}

impl Transport for ProcessTransport {
    fn describe(&mut self) -> Result<String, PluginError> {
        let outcome = match self.request(host::DESCRIBE, &[]) {
            Ok(ChildMessage::Described { descriptor, .. }) => String::from_utf8(descriptor)
                .map_err(|_| {
                    PluginError::new(codes::DESCRIPTOR_MISMATCH, "the descriptor is not UTF-8")
                }),
            Ok(_) => Err(self.violation("another reply to describe")),
            Err(error) => Err(error),
        };
        if outcome.is_err() {
            self.discard_worker();
        }
        outcome
    }

    fn begin(&mut self, context: &[u8]) -> Call {
        self.call(host::BEGIN, &[context])
    }

    fn pass(&mut self, pass: u32, direction: u32) -> Call {
        self.call(host::PASS, &[&pass.to_le_bytes(), &direction.to_le_bytes()])
    }

    fn video(&mut self, time: i64, width: u32, height: u32, format: u32, data: &[u8]) -> Call {
        let (time, width, height, format) = (
            time.to_le_bytes(),
            width.to_le_bytes(),
            height.to_le_bytes(),
            format.to_le_bytes(),
        );
        let placed = self.placed.take().filter(|_| data.is_empty());
        let shared = match placed {
            Some(len) => Some(len),
            None => match self.region_for(data.len()) {
                Ok(Some(region)) => {
                    region.as_mut_slice()[..data.len()].copy_from_slice(data);
                    Some(data.len())
                }
                Ok(None) => None,
                Err(error) => {
                    self.discard_worker();
                    return Err(error.into_call_error());
                }
            },
        };
        if let Some(len) = shared {
            let length = u64::try_from(len).unwrap_or(u64::MAX).to_le_bytes();
            self.call(
                host::VIDEO_SHARED,
                &[
                    &time,
                    &width,
                    &height,
                    &format,
                    &0_u64.to_le_bytes(),
                    &length,
                ],
            )
        } else {
            self.call(host::VIDEO, &[&time, &width, &height, &format, data])
        }
    }

    fn frame_buffer(&mut self, len: usize) -> Option<&mut [u8]> {
        self.placed = None;
        if !matches!(self.region_for(len), Ok(Some(_))) {
            return None;
        }
        self.placed = Some(len);
        match &mut self.frames {
            Frames::Shared(region) => region.as_mut_slice().get_mut(..len),
            Frames::Unmade | Frames::Pipe => None,
        }
    }

    fn audio(&mut self, block: &AudioInput) -> Call {
        let samples = block
            .samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes())
            .collect::<Vec<_>>();
        self.call(
            host::AUDIO,
            &[
                &block.start.ticks().to_le_bytes(),
                &block.start_sample.to_le_bytes(),
                &block.frames.to_le_bytes(),
                &block.rate.to_le_bytes(),
                &block.channels.to_le_bytes(),
                &samples,
            ],
        )
    }

    fn end(&mut self) -> Call {
        let outcome = self.call(host::END, &[]);
        if outcome.is_ok() {
            if self.pool.is_some() {
                self.end_clean = true;
            } else {
                self.finish();
            }
        }
        outcome
    }

    fn supplied(&self) -> Vec<SuppliedFile> {
        self.read.values().cloned().collect()
    }

    fn discard(&mut self) {
        self.discard_worker();
    }

    #[cfg(test)]
    fn worker_pid(&self) -> Option<u32> {
        self.pid()
    }
}

impl Drop for ProcessTransport {
    fn drop(&mut self) {
        if self.try_return_to_pool() {
            return;
        }
        self.finish();
    }
}
