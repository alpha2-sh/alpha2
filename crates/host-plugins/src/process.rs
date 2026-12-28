//! Runs a native plugin in a worker process, optionally reusing idle workers through a
//! [`WorkerPool`].

use std::collections::BTreeMap;
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use alpha2_engine::extract::AudioInput;
use alpha2_host_worker::{
    CancelCheck, HandedRegion, IdlePool, Killed, LiveWorker, Parked, SHUTDOWN_GRACE, WorkerKind,
};
use alpha2_media::CancelToken;
use alpha2_model::SuppliedFile;

use super::wire::{self, ChildMessage, Load, WireError, host};
use super::{
    CANCELLED, Call, Collected, FramePath, GpuPolicy, LogBudget, MAX_FAIL_BYTES, MAX_LOG_BYTES,
    OutputCap, PluginError, Transport, WorkerCommand, bounded_text, codes,
};

/// Default maximum number of idle plugin workers kept in a [`WorkerPool`].
pub const DEFAULT_MAX_IDLE_WORKERS: usize = 2;
/// Default duration an idle plugin worker stays in a [`WorkerPool`] before eviction.
pub const DEFAULT_IDLE_TTL: Duration = Duration::from_secs(60);

const KIND: WorkerKind = WorkerKind {
    name: "plugin",
    title: "plugin worker",
    shutdown: host::SHUTDOWN,
};

/// The worker and the log budget of its run.
struct PluginWorker {
    live: LiveWorker,
    log: Arc<Mutex<LogBudget>>,
}

impl Parked for PluginWorker {
    fn is_alive(&self) -> bool {
        self.live.is_alive()
    }

    fn terminate(self) {
        self.live.terminate();
    }
}

fn cancel_check(cancel: &CancelToken) -> CancelCheck {
    let cancel = cancel.clone();
    Arc::new(move || cancel.is_cancelled())
}

/// The details and message of a worker that ended without its reply.
fn crash(status: Option<ExitStatus>) -> PluginError {
    let mut details = serde_json::Map::new();
    let ended = alpha2_host_worker::ended(status);
    let message = match (ended.signal, ended.exit) {
        (Some(signal), _) => {
            details.insert("signal".to_owned(), signal.into());
            if signal == 9 {
                "the plugin process was killed (signal 9), possibly for running out of memory"
                    .to_owned()
            } else {
                format!("the plugin process crashed (signal {signal})")
            }
        }
        (None, Some(code)) => {
            details.insert("exit".to_owned(), code.into());
            if cfg!(windows) {
                format!("the plugin process ended without its reply (exit code {code:#010x})")
            } else {
                format!("the plugin process ended without its reply (exit code {code})")
            }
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

#[derive(Debug)]
pub(super) enum Frames {
    Unmade,
    Shared(alpha2_os::SharedRegion),
    Pipe,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct PoolKey {
    pub(super) artifact_sha256: String,
    pub(super) gpu_policy: GpuPolicy,
    pub(super) call_deadline: Duration,
    pub(super) command: WorkerCommand,
}

/// Bounded pool of idle native plugin worker processes reused across runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerPool {
    idle: IdlePool<PoolKey, PluginWorker>,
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
        Self {
            idle: IdlePool::new(KIND.name, max_idle, idle_ttl),
        }
    }

    /// Stops and reaps every idle worker immediately and halts the reaper thread; idempotent.
    pub fn shutdown(&self) {
        self.idle.shutdown();
    }

    /// Number of idle workers currently parked in the pool.
    #[must_use]
    pub fn idle_count(&self) -> usize {
        self.idle.idle_count()
    }
}

impl Default for WorkerPool {
    fn default() -> Self {
        Self::new()
    }
}

/// A native plugin in a worker process.
pub(super) struct ProcessTransport {
    worker: Option<PluginWorker>,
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
        if let Some(worker) = pool.idle.take(&key) {
            worker.live.watch_cancel(cancel_check(cancel));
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
        let mut spawn = Command::new(&command.program);
        spawn
            .args(&command.args)
            .envs(command.envs.iter().map(|(key, value)| (key, value)));
        let log = Arc::new(Mutex::new(LogBudget::default()));
        let errors_log = Arc::clone(&log);
        let live = LiveWorker::start(
            KIND,
            spawn,
            cancel_check(cancel),
            None,
            MAX_LOG_BYTES,
            move |line| {
                errors_log
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .log(line);
            },
        )
        .map_err(|error| PluginError::new(codes::LOAD_FAILED, error.to_string()))?;
        let mut transport = Self {
            worker: Some(PluginWorker { live, log }),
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
        transport.read_hello()?;
        Ok(transport)
    }

    fn read_hello(&mut self) -> Result<(), PluginError> {
        let failed = |why: String| PluginError::new(codes::LOAD_FAILED, why);
        self.arm(self.deadline);
        let hello = self.worker.as_mut().map_or_else(
            || Err(WireError::Closed { clean: true }),
            |worker| {
                worker
                    .live
                    .read_magic(&wire::MAGIC)
                    .and_then(|()| worker.live.read(wire::MAX_CHILD_FRAME_BYTES))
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
                    worker.live.kill(Killed::Wire);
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
            worker.live.arm(deadline);
        }
    }

    fn disarm(&self) {
        if let Some(worker) = &self.worker {
            worker.live.disarm();
        }
    }

    /// Kills the worker for breaking the wire.
    fn violation(&mut self, what: &str) -> PluginError {
        if let Some(worker) = &self.worker {
            worker.live.kill(Killed::Wire);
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
        let killed_first = self.worker.as_ref().and_then(|worker| worker.live.killed());
        let status = match killed_first {
            Some(_) => None,
            None => self
                .worker
                .as_ref()
                .and_then(|worker| worker.live.exit_status()),
        };
        let killed = self.worker.as_ref().and_then(|worker| worker.live.killed());
        let failure = match killed {
            Some(Killed::Cancelled) => PluginError::new(CANCELLED, "the extraction was cancelled"),
            Some(Killed::Deadline) => PluginError::new(
                codes::LIMIT,
                format!("a plugin call ran longer than {} ms", deadline.as_millis()),
            ),
            Some(Killed::Wire | Killed::Memory) => self
                .broken
                .clone()
                .unwrap_or_else(|| wire_violation(&error.to_string())),
            None if status.is_none() => {
                if let Some(worker) = &self.worker {
                    worker.live.kill(Killed::Wire);
                }
                wire_violation(&format!("{error} while the worker lives"))
            }
            None => crash(status),
        };
        self.broken = Some(failure.clone());
        failure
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
        let Some(expected_seq) = self
            .worker
            .as_mut()
            .map(|worker| worker.live.next_sequence())
        else {
            return Err(wire_violation("the worker has ended"));
        };
        self.collected = Collected::default();
        let mut latched: Option<PluginError> = None;
        self.arm(deadline);
        let written = match self.worker.as_mut() {
            Some(worker) => {
                worker
                    .live
                    .write(tag, parts, region.map(|region| region as &dyn HandedRegion))
            }
            None => Err(WireError::Closed { clean: true }),
        };
        let reply = written.and_then(|()| {
            loop {
                let message = {
                    let Some(worker) = self.worker.as_mut() else {
                        break Err(WireError::Closed { clean: true });
                    };
                    match worker
                        .live
                        .read(wire::MAX_CHILD_FRAME_BYTES)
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
        let payload = match self
            .worker
            .as_ref()
            .map(|worker| worker.live.region_payload(&region))
        {
            Some(Ok(payload)) => payload,
            Some(Err(error)) => return Ok(Err(format!("the memory cannot be shared: {error}"))),
            None => return Err(wire_violation("the worker has ended")),
        };
        match self.exchange(host::REGION, &[&payload], Some(&region), self.deadline)? {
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
        self.worker.as_ref().and_then(|worker| worker.live.pid())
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
        self.worker = None;
    }

    fn try_return_to_pool(&mut self) -> bool {
        if !self.end_clean || self.tainted {
            return false;
        }
        let Some((pool, key)) = self.pool.take() else {
            return false;
        };
        if pool.idle.is_shut_down() {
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
            if worker.live.unwatch() {
                *worker.log.lock().unwrap_or_else(PoisonError::into_inner) = LogBudget::default();
                pool.idle.put(key, worker);
            } else {
                worker.terminate();
            }
            return true;
        }
        self.kill_and_reap();
        true
    }

    /// Asks the worker to end and leaves it to a reaper thread, which kills it past a grace.
    fn finish(&mut self) {
        if let Some(worker) = self.worker.as_mut() {
            worker.live.finish();
        }
    }
}

#[cfg(test)]
pub(super) fn spawn_reaper(
    child: std::process::Child,
    job: Option<alpha2_os::KillOnCloseJob>,
    report: bool,
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
) {
    alpha2_host_worker::spawn_reaper(KIND, child, job, report, spawn);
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
